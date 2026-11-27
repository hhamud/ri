//! Entrypoint for the persistent in-cage worker binary (`ri-cage-worker`).
//!
//! Reads length-prefixed `rkyv` [`WorkerRequest`] frames from stdin, validates
//! them zero-copy with `bytecheck`, dispatches them concurrently across a
//! bounded thread pool, and writes length-prefixed `rkyv` [`WorkerResponse`]
//! frames back to stdout. Exits cleanly when stdin hits EOF.

use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use parking_lot::Mutex;

use ri_cage_worker::ops::WorkerState;
use ri_cage_worker::protocol::{
    alloc_aligned_frame, encode_response, ArchivedRequestFrame, WorkerResponse,
};

struct CliArgs {
    workspace: PathBuf,
    watch: bool,
}

fn parse_args() -> Result<CliArgs> {
    let mut workspace: Option<PathBuf> = None;
    let mut watch = true;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--workspace" => {
                let val = args.next().context("--workspace requires a path")?;
                workspace = Some(PathBuf::from(val));
            }
            "--no-watch" => {
                watch = false;
            }
            other => bail!("unknown ri-cage-worker flag: {other}"),
        }
    }

    let workspace = match workspace {
        Some(p) => p,
        None => std::env::current_dir().context("resolve current directory")?,
    };
    Ok(CliArgs { workspace, watch })
}

fn main() -> Result<()> {
    let args = parse_args()?;
    let state = Arc::new(WorkerState::new(args.workspace, args.watch)?);

    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("ri-worker-{i}"))
        .build()
        .context("build worker thread pool")?;

    let stdout = Arc::new(Mutex::new(BufWriter::with_capacity(
        256 * 1024,
        io::stdout(),
    )));
    let stdin = io::stdin();
    let mut reader = BufReader::with_capacity(256 * 1024, stdin.lock());
    let mut len_buf = [0u8; 4];

    loop {
        match reader.read_exact(&mut len_buf) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(err).context("read request length prefix"),
        }
        let len = u32::from_le_bytes(len_buf) as usize;
        let mut buf = match alloc_aligned_frame(len) {
            Ok(buf) => buf,
            Err(err) => {
                let resp = WorkerResponse::err(0, err);
                write_response(&stdout, &resp);
                break;
            }
        };
        if let Err(err) = reader.read_exact(&mut buf) {
            if err.kind() == io::ErrorKind::UnexpectedEof {
                break;
            }
            return Err(err).context("read request payload");
        }

        let frame = match ArchivedRequestFrame::from_aligned_vec(buf) {
            Ok(frame) => frame,
            Err(err) => {
                let resp = WorkerResponse::err(0, err);
                write_response(&stdout, &resp);
                continue;
            }
        };

        let state = Arc::clone(&state);
        let stdout = Arc::clone(&stdout);
        pool.spawn(move || {
            let id = frame.id();
            let resp = match frame.to_owned_request() {
                Ok(req) => state.handle(req),
                Err(err) => WorkerResponse::err(id, err),
            };
            write_response(&stdout, &resp);
        });
    }

    // Drain in-flight work before exiting.
    drop(pool);
    if let Some(mut out) = stdout.try_lock() {
        let _ = out.flush();
    }
    Ok(())
}

fn write_response(stdout: &Mutex<BufWriter<io::Stdout>>, resp: &WorkerResponse) {
    let Ok(bytes) = encode_response(resp) else {
        return;
    };
    let len = (bytes.len() as u32).to_le_bytes();
    let mut guard = stdout.lock();
    let _ = guard.write_all(&len);
    let _ = guard.write_all(&bytes);
    let _ = guard.flush();
}
