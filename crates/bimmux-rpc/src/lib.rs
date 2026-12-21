//! Local Revit Named Pipe RPC transport, live instance discovery, and read-only model guards.

pub mod guards;
pub mod pipe;

pub use guards::{
    empty_guards_config, guards_file_path, is_doc_guarded, load_guards_config, lock_guard,
    save_guards_config, unlock_guard,
};
pub use pipe::{
    call_pipe, discover_instances, instances_dir, probe_targets, resolve_target, select_target,
    InstanceMeta, LiveTarget,
};
