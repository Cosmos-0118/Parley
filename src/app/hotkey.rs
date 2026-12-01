use global_hotkey::hotkey::{Code, HotKey, Modifiers};

pub fn parse(spec: &str) -> Result<HotKey, String> {
    let mut mods = Modifiers::empty();
    let mut key = None;
    for part in spec.split('+') {
        let part = part.trim().to_ascii_lowercase();
        if part.is_empty() {
            continue;
        }
        match part.as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "shift" => mods |= Modifiers::SHIFT,
            "alt" | "option" => mods |= Modifiers::ALT,
            "win" | "super" | "meta" => mods |= Modifiers::META,
            other => {
                if key.is_some() {
                    return Err(format!("hotkey '{spec}' has two keys"));
                }
                key = Some(code_from(other).ok_or_else(|| format!("unknown key '{other}'"))?);
            }
        }
    }
    let key = key.ok_or_else(|| format!("hotkey '{spec}' has no key"))?;
    let mods = (!mods.is_empty()).then_some(mods);
    Ok(HotKey::new(mods, key))
}

fn code_from(name: &str) -> Option<Code> {
    if let Some(ch) = name.chars().next().filter(|_| name.len() == 1) {
        if let Some(code) = letter(ch).or_else(|| digit(ch)) {
            return Some(code);
        }
    }
    match name {
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "space" => Some(Code::Space),
        "escape" | "esc" => Some(Code::Escape),
        _ => None,
    }
}

fn letter(ch: char) -> Option<Code> {
    Some(match ch {
        'a' => Code::KeyA,
        'b' => Code::KeyB,
        'c' => Code::KeyC,
        'd' => Code::KeyD,
        'e' => Code::KeyE,
        'f' => Code::KeyF,
        'g' => Code::KeyG,
        'h' => Code::KeyH,
        'i' => Code::KeyI,
        'j' => Code::KeyJ,
        'k' => Code::KeyK,
        'l' => Code::KeyL,
        'm' => Code::KeyM,
        'n' => Code::KeyN,
        'o' => Code::KeyO,
        'p' => Code::KeyP,
        'q' => Code::KeyQ,
        'r' => Code::KeyR,
        's' => Code::KeyS,
        't' => Code::KeyT,
        'u' => Code::KeyU,
        'v' => Code::KeyV,
        'w' => Code::KeyW,
        'x' => Code::KeyX,
        'y' => Code::KeyY,
        'z' => Code::KeyZ,
        _ => return None,
    })
}

fn digit(ch: char) -> Option<Code> {
    Some(match ch {
        '0' => Code::Digit0,
        '1' => Code::Digit1,
        '2' => Code::Digit2,
        '3' => Code::Digit3,
        '4' => Code::Digit4,
        '5' => Code::Digit5,
        '6' => Code::Digit6,
        '7' => Code::Digit7,
        '8' => Code::Digit8,
        '9' => Code::Digit9,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_shortcut() {
        let hotkey = parse("ctrl+shift+w").unwrap();
        assert_eq!(hotkey.key, Code::KeyW);
        assert!(hotkey.mods.contains(Modifiers::CONTROL));
        assert!(hotkey.mods.contains(Modifiers::SHIFT));
    }
}
