use pm_services::ServiceErrorCode;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Service(ServiceErrorCode),
    /// Preserve the kernel's diagnostic locally while retaining typed copy.
    Kernel {
        code: ServiceErrorCode,
        detail: String,
    },
    /// Inspectable technical reason, never used as product copy.
    Unsupported(&'static str),
    Stale,
    Busy,
    /// Rename refused: the project has work a session left without saving,
    /// which its next open offers to recover.
    UnsavedWork,
    /// Rename refused: the project is a file, renamed by opening it.
    RenameByOpening,
}
