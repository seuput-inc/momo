use super::{Handled, IpcContext};
use serde_json::Value;

pub(super) fn command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    crate::profiles::ipc::ipc_profiles_command(ctx, args, crate::pool::project_sessions_busy)
}
