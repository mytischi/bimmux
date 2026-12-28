//! Unified `.bimmux/` workspace configuration (`project.yaml`, `dashboard.yaml`, `issues.json`)
//! and canonical RFC-4122 buildingSMART BCF 2.1 ZIP exporter shared across CLI, Clash, and Cockpit.

pub mod bcf;
pub mod config;
pub mod family_map;
pub mod issues;
pub mod metrics;
pub mod zones;

pub use bcf::{
    export_issues_bcf21_zip, write_bcf21_zip_to_file, write_bcf21_zip_to_vec, BcfCamera,
    BcfColorGroup, BcfComment, BcfComponent, BcfTopic,
};
pub use config::{
    default_international_classify_rules, discover_workspace, find_project_yaml,
    find_target_write_block, load_dashboard_yaml,
    load_project_yaml, BaselineDef, CheckDef, ClassifyRule, ControlsDef, DashboardConfig,
    DiscoveredWorkspace, ElementMatcher, MetricSpec, ProjectConfig, SourceDef, StringOrList,
    TargetDef, TargetWriteBlock, TileLayout, DASHBOARD_SCHEMA_V1, ISSUES_SCHEMA_V1,
    PROJECT_SCHEMA_V1, TARGET_MODE_WRITABLE,
};
pub use issues::{
    add_comment, create_issue, issues_file_path, load_issues, load_issues_json, save_issues,
    update_issue, AddCommentReq, CreateIssueReq, IssueComment, IssueTicket, IssuesStore,
    UpdateIssueReq,
};
pub use zones::{
    derive_storey_envelopes, envelopes_to_ir_area_elements, DeriveZonesOptions, StoreyEnvelope,
};
