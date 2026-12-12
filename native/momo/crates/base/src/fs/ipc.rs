//! Workspace page resources owned by the base crate.
use crate::ipc::{Handled, IpcContext};
use serde_json::Value;

/// Forget the URL on the first release by the owning page.
pub fn ipc_media_release(ctx: IpcContext, args: Vec<Value>) -> Handled {
    super::media::release(args.first(), super::media::owner(&ctx));
    Box::pin(async { Ok(None) })
}
