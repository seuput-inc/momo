/// Retry only OpenClipboard failures. The wait runs on the calling blocking worker
/// after an attempt has released the UI thread.
pub(crate) fn retry_open<T>(
    mut open: impl FnMut() -> std::io::Result<T>,
    mut wait: impl FnMut(std::time::Duration),
) -> Result<T, String> {
    let mut retries = 19;
    loop {
        match open() {
            Ok(opened) => return Ok(opened),
            Err(last) if retries == 0 => {
                return Err(format!("the clipboard is held by another program: {last}"));
            }
            Err(_) => {
                retries -= 1;
                wait(std::time::Duration::from_millis(10));
            }
        }
    }
}
