/// Today's `PM.tc`: `HH:MM:SS:FF` at the composition rate.
pub fn timecode(seconds: f64, fps: f64) -> String {
    let fps = if fps.is_finite() && fps > 0. {
        fps
    } else {
        30.
    };
    let whole = fps.round().max(1.) as i64;
    let frames = (seconds.max(0.) * fps + 1e-6).floor() as i64;
    let (f, s) = (frames % whole, frames / whole);
    format!("{:02}:{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60, f)
}
