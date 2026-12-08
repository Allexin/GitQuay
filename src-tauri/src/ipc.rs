//! `tauri-specta` IPC builder and TypeScript bindings export utilities.

use std::path::Path;

use specta_typescript::{BigIntExportBehavior, Typescript};
use tauri_specta::{collect_commands, Builder};

use crate::commands;

/// Builds the configured `tauri-specta` builder with all registered IPC commands.
pub fn build_specta_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new().commands(collect_commands![
        commands::get_app_info,
        commands::list_local_changes,
        commands::get_file_diff,
        commands::launch_file_diff,
        commands::list_local_ignore,
        commands::add_local_ignore,
        commands::remove_local_ignore,
        commands::suggest_commit_prefix,
        commands::commit_only,
        commands::commit_and_push,
        commands::push_unpushed,
        commands::revert_local_changes,
        commands::get_branch_naming_rules,
        commands::preview_branch_name,
        commands::list_branch_tree,
        commands::toggle_favorite_branch,
        commands::create_branch,
        commands::delete_local_branch,
        commands::preflight_switch_branch,
        commands::switch_branch,
        commands::diff_with_branch,
        commands::get_branch_file_diff,
        commands::launch_branch_file_diff,
        commands::preflight_integrate_branch,
        commands::integrate_branch_into_current,
        commands::integrate_current_into_branch,
        commands::get_transaction_state,
        commands::resolve_transaction_conflict,
        commands::continue_transaction,
        commands::apply_transaction,
        commands::cancel_transaction,
        commands::resume_transaction,
    ])
}

/// Exports TypeScript bindings for all registered commands to `output_path`,
/// stripping trailing horizontal whitespace per line so `git diff --check` stays clean.
pub fn export_typescript_bindings(output_path: impl AsRef<Path>) -> Result<(), String> {
    let output_path = output_path.as_ref();
    build_specta_builder()
        .export(
            Typescript::default()
                .bigint(BigIntExportBehavior::Number)
                .header("// @ts-nocheck\n"),
            output_path,
        )
        .map_err(|err| format!("Failed to export TypeScript bindings: {err}"))?;

    let raw = std::fs::read_to_string(output_path)
        .map_err(|err| format!("Failed to read exported TypeScript bindings: {err}"))?;
    let mut normalized = raw
        .replace("\r\n", "\n")
        .lines()
        .map(|line| line.trim_end_matches([' ', '\t']))
        .collect::<Vec<_>>()
        .join("\n");
    normalized.push('\n');

    std::fs::write(output_path, normalized)
        .map_err(|err| format!("Failed to normalize exported TypeScript bindings: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn exports_typescript_bindings_with_registered_commands() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let output = dir.path().join("bindings.ts");

        export_typescript_bindings(&output).expect("bindings export should succeed");

        let generated = std::fs::read_to_string(&output).expect("bindings file should be readable");
        for expected in [
            "getAppInfo",
            "listLocalChanges",
            "getFileDiff",
            "launchFileDiff",
            "listLocalIgnore",
            "addLocalIgnore",
            "removeLocalIgnore",
            "suggestCommitPrefix",
            "commitOnly",
            "commitAndPush",
            "pushUnpushed",
            "revertLocalChanges",
            "getBranchNamingRules",
            "previewBranchName",
            "listBranchTree",
            "toggleFavoriteBranch",
            "createBranch",
            "deleteLocalBranch",
            "preflightSwitchBranch",
            "switchBranch",
            "diffWithBranch",
            "getBranchFileDiff",
            "launchBranchFileDiff",
            "preflightIntegrateBranch",
            "integrateBranchIntoCurrent",
            "integrateCurrentIntoBranch",
            "getTransactionState",
            "resolveTransactionConflict",
            "continueTransaction",
            "applyTransaction",
            "cancelTransaction",
            "resumeTransaction",
            "AppInfo",
            "AppError",
            "LocalChangesResponse",
            "CommitResult",
            "PushUnpushedResult",
            "RevertLocalChangesResult",
            "BranchNamingRulesResponse",
            "BranchNamePreview",
            "BranchTreeResponse",
            "CreateBranchResult",
            "DeleteLocalBranchResult",
            "SwitchBranchPreflightResult",
            "SwitchBranchResult",
            "BranchDiffResponse",
            "IntegrateBranchIntoCurrentResult",
            "IntegrateCurrentIntoBranchResult",
            "OlderFileWarning",
            "TransactionStatusResponse",
            "ResolveTransactionConflictRequest",
            "ContinueTransactionRequest",
            "ApplyTransactionRequest",
            "CancelTransactionRequest",
        ] {
            assert!(
                generated.contains(expected),
                "generated bindings should expose {expected}"
            );
        }
    }

    #[test]
    #[ignore = "Run explicitly to regenerate src/bindings.ts: cargo test export_bindings_to_frontend -- --ignored"]
    fn export_bindings_to_frontend() {
        let bindings_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src")
            .join("bindings.ts");
        export_typescript_bindings(&bindings_path).expect("bindings export should succeed");
    }

    #[test]
    fn committed_frontend_bindings_are_in_sync() {
        let bindings_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src")
            .join("bindings.ts");

        let dir = tempfile::tempdir().expect("tempdir should be created");
        let generated_path = dir.path().join("bindings.ts");
        export_typescript_bindings(&generated_path).expect("bindings export should succeed");

        let expected = std::fs::read_to_string(&generated_path)
            .expect("generated bindings should be readable")
            .replace("\r\n", "\n");
        let actual = std::fs::read_to_string(&bindings_path)
            .expect("src/bindings.ts should exist and be readable")
            .replace("\r\n", "\n");

        assert_eq!(
            actual, expected,
            "src/bindings.ts is out of sync with Rust IPC definitions; regenerate it"
        );
    }
}
