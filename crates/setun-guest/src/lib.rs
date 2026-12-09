mod mem;
pub use mem::evaluate as evaluate_mem;
#[cfg(target_arch = "wasm32")]
mod abi;
use serde_json::{Value, json};
pub fn evaluate(script: &str, state: Value) -> Value {
    use rhai::{Dynamic, Engine, Scope};
    use std::{cell::RefCell, rc::Rc};
    let stdout = Rc::new(RefCell::new(String::new()));
    let overflow = Rc::new(std::cell::Cell::new(false));
    let mut engine = Engine::new();
    engine
        .set_max_operations(100_000)
        .set_max_string_size(65536)
        .set_max_array_size(4096)
        .set_max_map_size(4096)
        .set_max_expr_depths(32, 32)
        .set_max_call_levels(32);
    engine.disable_symbol("eval");
    let captured = stdout.clone();
    let exceeded = overflow.clone();
    engine.on_print(move |s| {
        let mut out = captured.borrow_mut();
        if out.len() + s.len() < 65536 {
            out.push_str(s);
            out.push('\n');
        } else {
            exceeded.set(true);
        }
    });
    let mut scope = Scope::new();
    let answer = (|| -> Result<(Value, Value), String> {
        if script.len() > 262144 {
            return Err("script exceeds 256 KiB".into());
        }
        validate_json(&state, 0)?;
        let initial = rhai::serde::to_dynamic(&state).map_err(|e| e.to_string())?;
        scope.push_dynamic("state", initial);
        let result = engine
            .eval_with_scope::<Dynamic>(&mut scope, script)
            .map_err(|e| e.to_string())?;
        let updated = scope.get_value::<Dynamic>("state").ok_or("missing state")?;
        // Check Rhai values before serde can normalize NaN/Infinity to null.
        // A shared node budget bounds both output trees before conversion.
        let mut remaining = 8192;
        validate_dynamic(&updated, 0, &mut remaining)?;
        validate_dynamic(&result, 0, &mut remaining)?;
        let state = rhai::serde::from_dynamic::<Value>(&updated).map_err(|e| e.to_string())?;
        let result = rhai::serde::from_dynamic::<Value>(&result).map_err(|e| e.to_string())?;
        validate_json(&state, 0)?;
        validate_json(&result, 0)?;
        if overflow.get() {
            return Err("stdout exceeds 64 KiB".into());
        }
        Ok((state, result))
    })();
    match answer {
        Ok((state, result)) => {
            json!({"ok":true,"state":state,"result":result,"stdout":*stdout.borrow()})
        }
        Err(error) => {
            json!({"ok":false,"state":state,"result":null,"stdout":*stdout.borrow(),"error":error})
        }
    }
}
fn validate_dynamic(
    value: &rhai::Dynamic,
    depth: usize,
    remaining: &mut usize,
) -> Result<(), String> {
    if depth > 32 {
        return Err("Rhai output nesting exceeds 32".into());
    }
    if *remaining == 0 {
        return Err("Rhai output exceeds 8192 nodes".into());
    }
    *remaining -= 1;
    if value.is::<rhai::FLOAT>() {
        if !value.as_float().map_err(|e| e.to_string())?.is_finite() {
            return Err("non-finite Rhai float cannot cross JSON boundary".into());
        }
    } else if value.is::<rhai::Array>() {
        let array = value
            .read_lock::<rhai::Array>()
            .ok_or("locked Rhai array")?;
        if array.len() > 4096 {
            return Err("array exceeds 4096".into());
        }
        for child in array.iter() {
            validate_dynamic(child, depth + 1, remaining)?;
        }
    } else if value.is::<rhai::Map>() {
        let map = value.read_lock::<rhai::Map>().ok_or("locked Rhai map")?;
        if map.len() > 4096 {
            return Err("map exceeds 4096".into());
        }
        for child in map.values() {
            validate_dynamic(child, depth + 1, remaining)?;
        }
    }
    // Unsupported leaf types are still rejected by serde conversion below.
    Ok(())
}
fn validate_json(value: &Value, depth: usize) -> Result<(), String> {
    if depth > 32 {
        return Err("JSON nesting exceeds 32".into());
    }
    match value {
        Value::Array(a) => {
            if a.len() > 4096 {
                return Err("array exceeds 4096".into());
            }
            for v in a {
                validate_json(v, depth + 1)?;
            }
        }
        Value::Object(m) => {
            if m.len() > 4096 {
                return Err("map exceeds 4096".into());
            }
            for (k, v) in m {
                if k.len() > 65536 {
                    return Err("key exceeds 64 KiB".into());
                }
                validate_json(v, depth + 1)?;
            }
        }
        Value::String(s) if s.len() > 65536 => return Err("string exceeds 64 KiB".into()),
        _ => {}
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn persistent_counter() {
        let a = evaluate("state.n += 1; print(state.n); state.n", json!({"n":0}));
        assert_eq!(a["ok"], true);
        assert_eq!(a["result"], 1);
        assert_eq!(a["stdout"], "1\n");
        let b = evaluate("state.n += 1; state.n", a["state"].clone());
        assert_eq!(b["state"]["n"], 2);
    }
}
