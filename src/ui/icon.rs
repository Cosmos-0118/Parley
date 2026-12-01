/// App logo, pre-rendered to raw RGBA by assets/icon.ico's source (assets/logo.png).
/// Only the sizes the app actually asks for are embedded.
const ICON_32: &[u8] = include_bytes!("../../assets/icon-32.rgba");
const ICON_64: &[u8] = include_bytes!("../../assets/icon-64.rgba");

pub fn rgba(size: u32) -> (Vec<u8>, u32, u32) {
    let bytes = if size <= 32 { ICON_32 } else { ICON_64 };
    let side = if size <= 32 { 32 } else { 64 };
    (bytes.to_vec(), side, side)
}
