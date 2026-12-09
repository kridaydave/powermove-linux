#[derive(Debug)]
pub enum Pending {
    File(std::path::PathBuf),
    ReceivedFile(std::path::PathBuf, bool),
    Library(String),
    Session(pm_kernel::session::SessionHandle),
}
