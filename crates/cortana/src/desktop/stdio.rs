use std::{
    io::{self, Read},
    pin::Pin,
};

use cortana_core::BoxError;
use serde_json::json;
#[cfg(unix)]
use std::{
    fs::File,
    os::{
        fd::AsFd,
        unix::{fs::FileTypeExt, net},
    },
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    runtime::Handle,
};
#[cfg(unix)]
use tokio::{
    net::{UnixStream, unix::pipe},
    signal::unix::{Signal, SignalKind, signal},
};

type Reader = BufReader<Pin<Box<dyn AsyncRead + Send>>>;
type Writer = Pin<Box<dyn AsyncWrite + Send>>;

pub(crate) struct Stdout {
    pub writer: Writer,
    pub ready: bool,
}

impl Stdout {
    pub(crate) fn open() -> Self {
        Self {
            #[cfg(windows)]
            writer: Box::pin(tokio::io::stdout()),
            #[cfg(unix)]
            writer: stdout_pipe().unwrap_or_else(|_| Box::pin(tokio::io::stdout())),
            ready: false,
        }
    }

    pub(crate) async fn fatal(&mut self, error: &str) {
        let _ =
            super::write_line(&mut self.writer, &json!({"event": "fatal", "error": error})).await;
    }
}

#[cfg(unix)]
fn stdout_pipe() -> io::Result<Writer> {
    let file = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let kind = file.metadata()?.file_type();
    if kind.is_socket() {
        Ok(Box::pin(socket(file)?))
    } else {
        Ok(Box::pin(pipe::Sender::from_file(file)?))
    }
}

pub(crate) struct Stdin {
    reader: Reader,
    signals: Signals,
}

impl Stdin {
    pub(crate) fn open() -> io::Result<Self> {
        #[cfg(windows)]
        let (signals, reader): (Signals, Pin<Box<dyn AsyncRead + Send>>) =
            (Signals, Box::pin(blocking_input(io::stdin())?));
        #[cfg(unix)]
        let (signals, reader) = {
            let signals = Signals {
                interrupt: signal(SignalKind::interrupt())?,
                terminate: signal(SignalKind::terminate())?,
            };
            let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
            let kind = file.metadata()?.file_type();
            let reader: Pin<Box<dyn AsyncRead + Send>> = if kind.is_socket() {
                Box::pin(socket(file)?)
            } else if kind.is_fifo() {
                Box::pin(pipe::Receiver::from_file(file)?)
            } else {
                // A terminal or special file may not register with the async I/O driver.
                // A blocked read on this thread doesn't keep the runtime alive on shutdown.
                Box::pin(blocking_input(file)?)
            };
            (signals, reader)
        };
        Ok(Self {
            reader: BufReader::new(reader),
            signals,
        })
    }

    pub(crate) async fn during_startup<T>(
        &mut self,
        work: impl Future<Output = Result<T, BoxError>>,
    ) -> Result<Option<T>, BoxError> {
        tokio::select! {
            biased;
            () = self.signals.wait() => Ok(None),
            result = async {
                if self.reader.fill_buf().await?.is_empty() {
                    Ok(None)
                } else {
                    // Keep any request bytes for the protocol reader once it is ready.
                    std::future::pending().await
                }
            } => result,
            result = work => result.map(Some),
        }
    }

    pub(crate) fn into_parts(self) -> (impl AsyncBufRead + Send + Unpin, impl Future<Output = ()>) {
        let Self {
            reader,
            mut signals,
        } = self;
        (reader, async move { signals.wait().await })
    }
}

#[cfg(windows)]
struct Signals;

#[cfg(windows)]
impl Signals {
    async fn wait(&mut self) {
        // GUI parents close stdin to request shutdown. No console is required.
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(unix)]
struct Signals {
    interrupt: Signal,
    terminate: Signal,
}

#[cfg(unix)]
impl Signals {
    async fn wait(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => (),
            _ = self.terminate.recv() => (),
        }
    }
}

#[cfg(unix)]
fn socket(file: File) -> io::Result<UnixStream> {
    // Node's child_process pipes on Unix are socket pairs.
    let stream = net::UnixStream::from(std::os::fd::OwnedFd::from(file));
    stream.set_nonblocking(true)?;
    UnixStream::from_std(stream)
}

fn blocking_input(mut file: impl Read + Send + 'static) -> io::Result<tokio::io::DuplexStream> {
    let (reader, mut writer) = tokio::io::duplex(8192);
    let handle = Handle::current();
    std::thread::Builder::new()
        .name("cortana-desktop-stdin".into())
        .spawn(move || {
            let mut bytes = [0; 8192];
            loop {
                match file.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(n) => {
                        if handle.block_on(writer.write_all(&bytes[..n])).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        tracing::warn!(%error, "Could not read desktop input");
                        break;
                    }
                }
            }
        })?;
    Ok(reader)
}
