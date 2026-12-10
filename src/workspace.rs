use crate::control::{Control, id};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    ffi::CString,
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
};
use std::{
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

pub const FILE_CAP: usize = 65536;
pub struct Workspace {
    root: PathBuf,
    dir: File,
}
impl Workspace {
    pub fn open(path: &Path) -> Result<Self> {
        let root = path
            .canonicalize()
            .context("workspace must already exist")?;
        ensure!(root.is_dir(), "workspace must be a directory");
        Ok(Self {
            dir: File::open(&root)?,
            root,
        })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn checked(&self, path: &str) -> Result<PathBuf> {
        let p = Path::new(path);
        ensure!(
            !p.as_os_str().is_empty() && p.components().all(|c| matches!(c, Component::Normal(_))),
            "path must contain only relative normal components"
        );
        ensure!(
            !p.components()
                .any(|c| c.as_os_str() == ".setun" || c.as_os_str() == ".git"),
            "reserved runtime/repository metadata path"
        );
        let joined = self.root.join(p);
        let resolved = if joined.exists() {
            joined.canonicalize()?
        } else {
            joined
                .parent()
                .context("missing parent")?
                .canonicalize()?
                .join(joined.file_name().context("missing filename")?)
        };
        ensure!(resolved.starts_with(&self.root), "path escapes workspace");
        let relative = resolved.strip_prefix(&self.root)?;
        ensure!(
            !relative
                .components()
                .any(|c| c.as_os_str() == ".setun" || c.as_os_str() == ".git"),
            "reserved runtime/repository metadata path"
        );
        // Capability-relative operations also enforce containment at open time.
        Ok(p.to_path_buf())
    }
    fn parent(&self, path: &str) -> Result<(File, CString)> {
        let p = self.checked(path)?;
        let mut dir = self.dir.try_clone()?;
        let parts = p.components().collect::<Vec<_>>();
        for component in &parts[..parts.len() - 1] {
            let name = CString::new(component.as_os_str().as_encoded_bytes())?;
            let fd = unsafe {
                libc::openat(
                    dir.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            ensure!(
                fd >= 0,
                "cannot open parent directory (symlinks are refused)"
            );
            dir = unsafe { File::from_raw_fd(fd) };
        }
        Ok((
            dir,
            CString::new(parts.last().unwrap().as_os_str().as_encoded_bytes())?,
        ))
    }
    pub fn read(&self, path: &str) -> Result<String> {
        let (dir, name) = self.parent(path)?;
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            // Report the real cause: a missing file used to be mislabelled as a symlink.
            let error = std::io::Error::last_os_error();
            match error.raw_os_error() {
                Some(libc::ELOOP) | Some(libc::EMLINK) => {
                    anyhow::bail!("cannot open file (symlinks are refused)")
                }
                Some(libc::ENOENT) => anyhow::bail!("file does not exist"),
                _ => anyhow::bail!("cannot open file: {error}"),
            }
        }
        let f = unsafe { File::from_raw_fd(fd) };
        ensure!(f.metadata()?.is_file(), "only regular files are readable");
        let mut bytes = Vec::new();
        f.take(FILE_CAP as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= FILE_CAP, "file exceeds 64 KiB cap");
        String::from_utf8(bytes).context("file is not UTF-8")
    }
    pub fn write(&self, path: &str, content: &str) -> Result<Value> {
        ensure!(content.len() <= FILE_CAP, "content exceeds 64 KiB cap");
        let (dir, name) = self.parent(path)?;
        let tmp = CString::new(format!(".setun-write-{}", id()))?;
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                tmp.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        ensure!(fd >= 0, "cannot create temporary file");
        let mut file = unsafe { File::from_raw_fd(fd) };
        let result = (|| -> Result<()> {
            file.write_all(content.as_bytes())?;
            file.sync_all()?;
            ensure!(
                unsafe {
                    libc::renameat(
                        dir.as_raw_fd(),
                        tmp.as_ptr(),
                        dir.as_raw_fd(),
                        name.as_ptr(),
                    )
                } == 0,
                "atomic rename failed"
            );
            dir.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            unsafe {
                libc::unlinkat(dir.as_raw_fd(), tmp.as_ptr(), 0);
            }
        }
        result?;
        Ok(json!({"written":path,"bytes":content.len()}))
    }
    pub fn shell(&self, command: &str, control: &Control) -> Result<Value> {
        ensure!(command.len() <= 8192, "command exceeds cap");
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(command)
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        let group = ProcessGroup(child.id());
        let mut out = child.stdout.take().context("missing stdout")?;
        let mut err = child.stderr.take().context("missing stderr")?;
        for fd in [out.as_raw_fd(), err.as_raw_fd()] {
            ensure!(
                unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } >= 0,
                "cannot configure output pipe"
            );
        }
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut truncated = false;
        let began = std::time::Instant::now();
        let mut interrupted = false;
        let status = loop {
            drain(&mut out, &mut stdout, &mut truncated)?;
            drain(&mut err, &mut stderr, &mut truncated)?;
            if control.reason().is_some() || began.elapsed() >= Duration::from_secs(10) {
                interrupted = true;
                break None;
            }
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        drop(group);
        let _ = child.wait();
        drain(&mut out, &mut stdout, &mut truncated)?;
        drain(&mut err, &mut stderr, &mut truncated)?;
        Ok(
            json!({"exit_code":status.and_then(|s|s.code()),"stdout":String::from_utf8_lossy(&stdout),"stderr":String::from_utf8_lossy(&stderr),"truncated":truncated,"interrupted":interrupted,"os_sandbox":false,"side_effects_may_have_occurred":interrupted}),
        )
    }
}
struct ProcessGroup(u32);
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: negative PID targets only the new child process group.
        unsafe {
            libc::kill(-(self.0 as i32), libc::SIGKILL);
        }
    }
}
fn drain(pipe: &mut impl Read, saved: &mut Vec<u8>, truncated: &mut bool) -> std::io::Result<()> {
    let mut buf = [0; 4096];
    // Bound work per poll so a prolific child cannot starve the deadline.
    for _ in 0..32 {
        let n = match pipe.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(e) => return Err(e),
        };
        if n == 0 {
            break;
        }
        let keep = n.min(FILE_CAP.saturating_sub(saved.len()));
        saved.extend_from_slice(&buf[..keep]);
        *truncated |= keep < n;
    }
    Ok(())
}
