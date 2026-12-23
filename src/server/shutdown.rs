use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;
use std::task::{Context, Poll};

use tokio_stream::Stream;
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

static SHUTDOWN: LazyLock<CancellationToken> = LazyLock::new(CancellationToken::new);

pub async fn announced(signal: impl Future<Output = ()>) {
    signal.await;
    SHUTDOWN.cancel();
}

pub struct UntilShutdown<S> {
    inner: Pin<Box<S>>,
    stop: Option<Pin<Box<WaitForCancellationFutureOwned>>>,
}

pub fn until_shutdown<S: Stream>(inner: S) -> UntilShutdown<S> {
    UntilShutdown {
        inner: Box::pin(inner),
        stop: Some(Box::pin(SHUTDOWN.clone().cancelled_owned())),
    }
}

impl<S: Stream> Stream for UntilShutdown<S> {
    type Item = S::Item;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<S::Item>> {
        let this = self.get_mut();
        let Some(stop) = this.stop.as_mut() else {
            return Poll::Ready(None);
        };
        if stop.as_mut().poll(cx).is_ready() {
            this.stop = None;
            return Poll::Ready(None);
        }
        this.inner.as_mut().poll_next(cx)
    }
}
