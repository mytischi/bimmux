//! Core Scene/BIM IR v0.1..v0.4 data model, canonical hashing, shared geometry defaults,
//! unified formula evaluator, CSV parser, OS path utilities, and structured error envelope.

pub mod annotations;
pub mod csv;
pub mod defaults;
pub mod drawing;
pub mod errors;
pub mod expr;
pub mod ir;
pub mod lossy;
pub mod paths;

pub use annotations::{element_annotations, severity_rank, winning_color, IrAnnotation};
pub use defaults::{geometry_defaults, GeometryDefaults};
pub use drawing::{
    is_drawing_kind, AnnotationType, Curve2, DrawingItem, DrawingView, DrawingsDoc,
};
pub use errors::{
    bimmux_data_dir, daemon_log_path, deterministic_uuid, events_log_path, format_unix_iso8601,
    now_ms, now_secs, record_cli_error, sha256_hex, CliError, EXIT_INTERNAL, EXIT_OK, EXIT_PARTIAL,
    EXIT_REVIT_API, EXIT_UNREACHABLE, EXIT_VALIDATION_OR_DIFF,
};
pub use expr::{eval_arith, eval_formula_str, eval_formula_val, eval_visible_cond};
pub use ir::{
    compute_canonical_hash, compute_document_geom_etag, compute_split_hashes, load_ir,
    parse_ir_or_ndjson, serialize_ndjson, validate_and_enrich_ir, LoadedIr, SplitHashes,
};
pub use lossy::{
    extract_element_lossy, format_lossy_summary_line, summarize_lossy_elements,
    summarize_lossy_slice, LossyInfo, LossySummary,
};
pub use paths::clean_windows_path;
