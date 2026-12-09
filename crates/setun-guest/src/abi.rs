//! Guest-owned single-request buffers. Only exact allocation tokens are accepted.
use std::cell::RefCell;
thread_local! {
 static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
 static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: i32) -> i32 {
    if !(1..=1_048_576).contains(&len) {
        return 0;
    }
    OUTPUT.with(|b| b.borrow_mut().clear());
    INPUT.with(|b| {
        let mut b = b.borrow_mut();
        b.clear();
        if b.try_reserve(len as usize).is_err() {
            return 0;
        }
        b.resize(len as usize, 0);
        b.as_mut_ptr() as i32
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn run(ptr: i32, len: i32) -> i64 {
    let input = INPUT.with(|b| {
        let mut b = b.borrow_mut();
        if b.is_empty() || len <= 0 || len as usize != b.len() || ptr != b.as_ptr() as i32 {
            return None;
        }
        Some(std::mem::take(&mut *b))
    });
    let Some(input) = input else {
        return 0;
    };
    let response = match serde_json::from_slice::<serde_json::Value>(&input) {
        Ok(v) if v.get("mode").is_some() => crate::evaluate_mem(v),
        Ok(v) => match v.get("script").and_then(|s| s.as_str()) {
            Some(script) if v.get("state").is_some() => crate::evaluate(script, v["state"].clone()),
            _ => {
                serde_json::json!({"ok":false,"state":v.get("state").cloned().unwrap_or_default(),"result":null,"stdout":"","error":"expected script string and state"})
            }
        },
        Err(e) => {
            serde_json::json!({"ok":false,"state":null,"result":null,"stdout":"","error":e.to_string()})
        }
    };
    let Ok(output) = serde_json::to_vec(&response) else {
        return 0;
    };
    if output.len() > 4 * 1024 * 1024 {
        return 0;
    }
    OUTPUT.with(|b| {
        let mut b = b.borrow_mut();
        *b = output;
        (((b.as_ptr() as u32 as u64) << 32) | b.len() as u64) as i64
    })
}
