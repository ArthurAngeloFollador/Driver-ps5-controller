//! `hidctl bench`: coleta de latência do DualSense no Linux (artigo, seção 4.3).
//!
//! Lê o controle pelo hidraw e, para cada relatório, guarda:
//!
//! * `t_read`: `CLOCK_MONOTONIC` no retorno do `read` (é o instante T2 do artigo);
//! * `t_done`: `CLOCK_MONOTONIC` depois da decodificação (`t_done - t_read` = custo do parser).
//!
//! T1 vem de fora (`scripts/t1.bt`, bpftrace) no mesmo relógio. Os registros ficam em memória
//! e só são gravados no fim, para que a escrita em disco não interfira na medição.

use crate::sources::poll_readable;
use hid_core::ps5::{Ps5Decoder, sequence};
use hid_core::{ControllerState, ReportDecoder};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

fn now_ns() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `ts` é uma struct válida e vive durante a chamada.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Coleta por `secs` segundos e grava `seq,t_read_ns,t_done_ns` em `out`.
pub fn bench(hidraw: &str, secs: u64, out: &str) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    let mut f = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(hidraw).map_err(e)?;
    let mut dec = Ps5Decoder;
    let mut st = ControllerState::default();
    let mut buf = [0u8; 4096];
    let mut rec: Vec<(u8, u64, u64)> = Vec::with_capacity(secs as usize * 300);
    let (mut erros, mut perdidos, mut dup) = (0u64, 0u64, 0u64);
    let mut prev: Option<u8> = None;

    let fim = now_ns() + secs * 1_000_000_000;
    eprintln!("coletando {secs} s de {hidraw}...");
    while now_ns() < fim {
        if !poll_readable(f.as_raw_fd(), Duration::from_millis(200)).map_err(e)? {
            continue;
        }
        let n = match f.read(&mut buf) {
            Ok(n) => n,
            Err(x) if x.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(x) => return Err(x.to_string()),
        };
        let t_read = now_ns();
        let ok = dec.decode(&buf[..n], &mut st).is_ok();
        let t_done = now_ns();
        let Some(seq) = sequence(&buf[..n]).filter(|_| ok) else {
            erros += 1;
            continue;
        };
        if let Some(p) = prev {
            match seq.wrapping_sub(p) {
                0 => dup += 1,
                1 => {}
                d => perdidos += d as u64 - 1,
            }
        }
        prev = Some(seq);
        rec.push((seq, t_read, t_done));
    }

    let mut w = BufWriter::new(File::create(out).map_err(e)?);
    writeln!(w, "seq,t_read_ns,t_done_ns").map_err(e)?;
    for (s, a, b) in &rec {
        writeln!(w, "{s},{a},{b}").map_err(e)?;
    }
    w.flush().map_err(e)?;
    let hz = rec.len() as f64 / secs as f64;
    println!("lidos={} erros={erros} perdidos={perdidos} dup={dup} taxa={hz:.1}Hz", rec.len() as u64 + erros);
    Ok(())
}
