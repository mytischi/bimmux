//! Re-exports of the canonical `.bimmux/issues.json` ticket store and buildingSMART BCF 2.1 ZIP
//! exporter from `bimmux-workspace` (zero duplicated structs, strict corrupt-file preservation,
//! stable RFC-4122 GUIDs, and valid BCF 2.1 `<Component>` XML).

pub use bimmux_workspace::bcf::export_issues_bcf21_zip as export_bcf21_zip;
pub use bimmux_workspace::issues::{
    add_comment, create_issue, issues_file_path, load_issues, save_issues, update_issue,
    AddCommentReq, CreateIssueReq, IssueComment, IssueTicket, IssuesStore as IssuesFile,
    UpdateIssueReq,
};
