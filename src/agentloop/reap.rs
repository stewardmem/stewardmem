use std::process::Child;

pub(crate) fn kill_and_reap(child: &mut Child, whose: &str) {
    if let Err(e) = child.kill()
        && e.kind() != std::io::ErrorKind::InvalidInput
    {
        tracing::debug!(error = %e, "{whose}: child already gone");
    }
    if let Err(e) = child.wait() {
        tracing::warn!(error = %e, "{whose}: reap failed");
    }
}
