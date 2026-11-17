//! Benchmarks no Linux (máquina hospedeira) sobre as mesmas gravações que a simulação
//! bare-metal reproduz.
//!
//! Rode com `cargo bench -p hid-bench --bench decode`. O Criterion executa cada função
//! milhares de vezes, descarta o ruído e informa o tempo por lote de 2500 relatórios (e a
//! vazão em relatórios por segundo).
//!
//! Os números são **tempo real** nesta máquina. Compare as **proporções** com as
//! contagens de instruções do simulador (`scripts/sim.sh`), não os valores absolutos: o
//! processador do seu PC e um microcontrolador são muito diferentes.

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use hid_core::{AnyDecoder, ControllerState, EventQueue, Kind, ReportDecoder, crc32, diff};
use hid_testkit::scenario::{self, Scenario};
use hid_testkit::Payload;
use std::hint::black_box;

/// Quantos relatórios por lote medido.
const N: usize = 2500;

/// Gera `N` relatórios crus de um cenário (USB, ou Bluetooth do PS4 se `bt`).
fn reports(kind: Kind, sc: Scenario, bt: bool) -> Vec<Vec<u8>> {
    if bt {
        return scenario::states(sc, N, 1).iter().enumerate().map(|(i, s)| scenario::encode_ps4_bt(s, i as u8)).collect();
    }
    scenario::reports(kind, sc, N, 250, 1)
        .into_iter()
        .map(|s| match s.payload { Payload::Report(r) => r, Payload::State(_) => unreachable!() })
        .collect()
}

/// Os casos medidos: PS4 e Xbox parados e em movimento (`mixed`), mais o PS4 via Bluetooth.
fn cases() -> Vec<(String, Kind, Vec<Vec<u8>>)> {
    let mut v = vec![];
    for sc in [Scenario::Idle, Scenario::Mixed] {
        v.push((format!("ps4-{}", sc.name()), Kind::Ps4, reports(Kind::Ps4, sc, false)));
        v.push((format!("xbox-{}", sc.name()), Kind::XboxBluetooth, reports(Kind::XboxBluetooth, sc, false)));
        v.push((format!("ps5-{}", sc.name()), Kind::Ps5, reports(Kind::Ps5, sc, false)));
    }
    v.push(("ps4bt-mixed".into(), Kind::Ps4, reports(Kind::Ps4, Scenario::Mixed, true)));
    v
}

/// Mede só a decodificação (bytes -> estado).
fn bench_decode(c: &mut Criterion) {
    let mut g = c.benchmark_group("decode");
    g.throughput(Throughput::Elements(N as u64));
    for (name, kind, reps) in cases() {
        g.bench_with_input(BenchmarkId::from_parameter(&name), &reps, |b, reps| {
            let mut dec = AnyDecoder::new(kind);
            let mut s = ControllerState::default();
            // `b.iter` repete o bloco muitas vezes e mede. `black_box` impede o compilador de
            // "descobrir" o resultado antecipadamente e pular o trabalho.
            b.iter(|| {
                for r in reps {
                    let _ = dec.decode(black_box(r), &mut s);
                }
                black_box(&s);
            });
        });
    }
    g.finish();
}

/// Mede uma iteração completa de driver: decodificar + comparar estados + esvaziar eventos.
fn bench_pipeline(c: &mut Criterion) {
    let mut g = c.benchmark_group("pipeline (decode+diff+drain)");
    g.throughput(Throughput::Elements(N as u64));
    for (name, kind, reps) in cases() {
        g.bench_with_input(BenchmarkId::from_parameter(&name), &reps, |b, reps| {
            let mut dec = AnyDecoder::new(kind);
            let mut q = EventQueue::new();
            b.iter(|| {
                let mut cur = ControllerState::default();
                for r in reps {
                    let mut next = cur;
                    if dec.decode(black_box(r), &mut next).is_ok() {
                        diff(&cur, &next, 0, &mut q);
                    }
                    while let Some(e) = q.pop() {
                        black_box(e);
                    }
                    cur = next;
                }
            });
        });
    }
    g.finish();
}

/// Mede só o CRC-32 de 74 bytes (o custo extra dos relatórios Bluetooth do PS4).
fn bench_crc(c: &mut Criterion) {
    let data = [0x5Au8; 74];
    c.bench_function("crc32/74B", |b| b.iter(|| crc32::crc32(black_box(&data))));
}

criterion_group!(benches, bench_decode, bench_pipeline, bench_crc);
criterion_main!(benches);
