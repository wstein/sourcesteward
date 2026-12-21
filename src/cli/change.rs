//! CLI arguments, help and handlers for change.
use super::*;

pub(super) fn run_change(args: crate::change::ChangeArgs) -> Result<u8> {
    Ok(crate::change::run(args, |root, name| {
        Ok(selected_repo(root, Some(name))?.path)
    }))
}

pub(super) fn run_claim(args: crate::change::ClaimArgs) -> Result<u8> {
    Ok(crate::change::run_claim(args, |root, name| {
        Ok(selected_repo(root, Some(name))?.path)
    }))
}

pub(super) fn run_data(args: crate::change::DataArgs) -> Result<u8> {
    Ok(crate::change::run_data(args, |root, name| {
        Ok(selected_repo(root, Some(name))?.path)
    }))
}

pub(super) fn run_clone(args: crate::change::CloneArgs) -> Result<u8> {
    Ok(crate::change::run_clone(args))
}
