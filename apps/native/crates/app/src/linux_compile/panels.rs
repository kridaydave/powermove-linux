pub fn format_facts(dimensions: [f64; 2], fps: f64) -> String {
    let fps = if (fps - fps.round()).abs() < 1e-6 {
        format!("{}", fps.round())
    } else {
        format!("{fps:.2}")
    };
    format!("{}×{} · {fps} fps", dimensions[0].round(), dimensions[1].round())
}
pub fn offline_summary(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => "1 file offline".into(),
        n => format!("{n} files offline"),
    }
}
