#[derive(Default)]
pub struct State {
    pub layers: Option<((u64, u64), Vec<crate::shader_panel::Layer>)>,
}
#[derive(Clone)]
pub struct Layer {
    pub code: std::sync::Arc<str>,
    pub id: String,
    pub kind: String,
    pub locked: bool,
}
