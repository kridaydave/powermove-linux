#[derive(Default)]
pub struct State;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cloud {
    pub id: String,
}
pub type CloudFiles = Vec<Cloud>;
