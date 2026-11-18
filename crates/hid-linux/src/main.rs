//! `hidctl`: a ferramenta de linha de comando do projeto.
//!
//! Reúne, em um só programa, tudo o que usamos no dia a dia:
//!
//! * `list`: mostra os controles que o Linux enxerga (hidraw e evdev);
//! * `watch`: mostra ao vivo o que o controle está enviando, já decodificado;
//! * `record` / `replay`: grava uma sessão em arquivo `.hidrec` e a reproduz depois;
//! * `gen` / `fixtures`: gera entradas sintéticas (sem precisar do controle);
//! * `blob`: prepara os dados que o firmware bare-metal embute;
//! * `sim-report`: analisa a saída da simulação bare-metal (latência e uso de CPU).
//!
//! Os argumentos são lidos à mão (sem biblioteca de CLI) para manter o código curto e
//! fácil de acompanhar para quem está aprendendo Rust.

mod bench;
mod simreport;
mod sources;

use hid_core::state::Buttons;
use hid_core::{AnyDecoder, ControllerState, Event, Kind};
use hid_testkit::harness::{Stats, run};
use hid_testkit::record::{self, Reader};
use hid_testkit::scenario::{self, Scenario};
use hid_testkit::{Payload, Sample, Source};
use sources::{EvdevSource, HidrawSource};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

const USAGE: &str = "\
hidctl: HID test environment

USAGE:
  hidctl list
  hidctl gen    --kind <ps4|xbox> --scenario <idle|sweep|mash|triggers|mixed> --out FILE
                [--count N=2500] [--rate HZ=250] [--seed N=1] [--ps4-bt]
  hidctl replay FILE [--print]
  hidctl watch  (--evdev /dev/input/eventN | --hidraw /dev/hidrawN --kind <ps4|xbox>)
                [--secs N] [--idle SECS=5] [--changes]
  hidctl bench  --hidraw /dev/hidrawN --out FILE [--secs N=50]     (DualSense: coleta de latencia)
  hidctl record --hidraw /dev/hidrawN --kind <ps4|xbox> --out FILE [--secs N=10]
  hidctl blob   FILE.hidrec OUT.bin        (compact blob embedded in the bare-metal firmware)
  hidctl sim-report [FILE|-] [--fixtures DIR=fixtures] [--clock MHZ,MHZ=48,133,400] [--cpi F=1.0]
                [--irq-instr N=50] [--rate HZ]    (analyse scripts/sim.sh output)
  hidctl fixtures DIR                      (regenerate the standard fixture set)
";

/// Resultado dos comandos: em caso de erro, uma mensagem de texto para mostrar ao usuário.
type Res<T> = Result<T, String>;

/// Argumentos da linha de comando. Cada função de leitura **remove** o que consumiu da
/// lista, então, no fim, `done()` pode reclamar de qualquer coisa que sobrou (erro de digitação).
struct Args(Vec<String>);

impl Args {
    /// Procura uma opção sem valor (ex.: `--print`). Devolve `true` se estava presente.
    fn flag(&mut self, name: &str) -> bool {
        match self.0.iter().position(|a| a == name) {
            Some(i) => { self.0.remove(i); true }
            None => false,
        }
    }
    /// Procura uma opção com valor (ex.: `--out arquivo`) e devolve o valor.
    fn opt(&mut self, name: &str) -> Res<Option<String>> {
        match self.0.iter().position(|a| a == name) {
            Some(i) => {
                if i + 1 >= self.0.len() { return Err(format!("{name} needs a value")); }
                let v = self.0.remove(i + 1);
                self.0.remove(i);
                Ok(Some(v))
            }
            None => Ok(None),
        }
    }
    /// Como `opt`, mas converte o valor para um número (ou usa `default` se a opção faltar).
    fn num<T: std::str::FromStr>(&mut self, name: &str, default: T) -> Res<T> {
        match self.opt(name)? {
            Some(v) => v.parse().map_err(|_| format!("bad value for {name}: {v}")),
            None => Ok(default),
        }
    }
    /// Lê `--kind` (ps4, ps5 ou xbox).
    fn kind(&mut self) -> Res<Option<Kind>> {
        match self.opt("--kind")? {
            Some(k) => Kind::parse(&k).map(Some).ok_or(format!("unknown kind {k} (ps4|ps5|xbox)")),
            None => Ok(None),
        }
    }
    /// Consome o próximo argumento posicional (sem nome de opção).
    fn positional(&mut self) -> Res<String> {
        if self.0.is_empty() { return Err("missing argument".into()); }
        Ok(self.0.remove(0))
    }
    /// Falha se sobrou algum argumento que ninguém reconheceu.
    fn done(&self) -> Res<()> {
        if self.0.is_empty() { Ok(()) } else { Err(format!("unexpected arguments: {:?}", self.0)) }
    }
}

/// Ponto de entrada: lê o subcomando, chama a função correspondente e converte o resultado
/// em código de saída do processo (0 = sucesso).
fn main() -> ExitCode {
    let mut argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.is_empty() || argv[0] == "-h" || argv[0] == "--help" {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let cmd = argv.remove(0);
    let mut a = Args(argv);
    let r = match cmd.as_str() {
        "list" => list(),
        "gen" => gen_cmd(&mut a),
        "replay" => replay(&mut a),
        "watch" => watch(&mut a),
        "record" => record_cmd(&mut a),
        "bench" => bench_cmd(&mut a),
        "blob" => blob(&mut a),
        "fixtures" => fixtures(&mut a),
        "sim-report" => sim_report(&mut a),
        _ => Err(format!("unknown command {cmd}\n\n{USAGE}")),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => { eprintln!("error: {e}"); ExitCode::FAILURE }
    }
}

/// Converte um erro de E/S em texto (usado com `.map_err(io_err)?`).
fn io_err(e: io::Error) -> String { e.to_string() }

/// `hidctl list`: lista os nós hidraw (bytes crus) e os gamepads evdev que o sistema enxerga.
fn list() -> Res<()> {
    println!("hidraw:");
    if let Ok(rd) = std::fs::read_dir("/sys/class/hidraw") {
        let mut v: Vec<_> = rd.flatten().collect();
        v.sort_by_key(|e| e.file_name());
        for e in v {
            let name = e.file_name();
            let uevent = std::fs::read_to_string(e.path().join("device/uevent")).unwrap_or_default();
            let get = |k: &str| uevent.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("?").trim().to_string();
            let node = format!("/dev/{}", name.to_string_lossy());
            let ok = File::open(&node).is_ok();
            println!("  {node:<14} id={:<22} {:<40} {}", get("HID_ID="), get("HID_NAME="), if ok { "" } else { "(no permission)" });
        }
    }
    println!("evdev gamepads:");
    if let Ok(rd) = std::fs::read_dir("/dev/input") {
        let mut v: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("event"))).collect();
        v.sort();
        for p in v {
            let Some(n) = sources::evdev_name(&p) else { continue };
            let lower = n.to_lowercase();
            if ["controller", "gamepad", "xbox", "wireless", "dualshock", "dualsense"].iter().any(|k| lower.contains(k)) {
                println!("  {:<20} {n}", p.display());
            }
        }
    }
    Ok(())
}

/// Lê `--scenario`.
fn parse_scenario(a: &mut Args) -> Res<Scenario> {
    let s = a.opt("--scenario")?.ok_or("--scenario required")?;
    Scenario::parse(&s).ok_or(format!("unknown scenario {s}"))
}

/// `hidctl gen`: gera um arquivo `.hidrec` com um cenário sintético (nenhum controle necessário).
fn gen_cmd(a: &mut Args) -> Res<()> {
    let kind = a.kind()?.ok_or("--kind required")?;
    let sc = parse_scenario(a)?;
    let out = a.opt("--out")?.ok_or("--out required")?;
    let count: usize = a.num("--count", 2500)?;
    let rate: u32 = a.num("--rate", 250)?;
    let seed: u64 = a.num("--seed", 1)?;
    let bt = a.flag("--ps4-bt");
    a.done()?;
    if bt && kind != Kind::Ps4 { return Err("--ps4-bt only applies to --kind ps4".into()); }
    let samples = if bt { ps4_bt_samples(sc, count, rate, seed) } else { scenario::reports(kind, sc, count, rate, seed) };
    let f = BufWriter::new(File::create(&out).map_err(io_err)?);
    record::write_all(f, kind, &samples).map_err(io_err)?;
    println!("wrote {} reports ({} / {}) to {out}", samples.len(), kind.name(), sc.name());
    Ok(())
}

/// Cenário do PS4 no formato **Bluetooth** (relatório 0x11, 78 bytes, com CRC válido).
fn ps4_bt_samples(sc: Scenario, count: usize, rate: u32, seed: u64) -> Vec<Sample> {
    let mut samples = scenario::reports(Kind::Ps4, sc, count, rate, seed);
    for (i, (s, st)) in samples.iter_mut().zip(scenario::states(sc, count, seed)).enumerate() {
        s.payload = Payload::Report(scenario::encode_ps4_bt(&st, i as u8));
    }
    samples
}

/// `hidctl fixtures DIR`: (re)gera o conjunto padrão de arquivos de teste: cada cenário para
/// PS4 e Xbox, mais o PS4 Bluetooth. Para cada um cria o `.hidrec` (usado no Linux) e o
/// `.bin` (embutido no firmware). Como a geração é determinística, os arquivos são sempre iguais.
fn fixtures(a: &mut Args) -> Res<()> {
    let dir = PathBuf::from(a.positional()?);
    a.done()?;
    std::fs::create_dir_all(&dir).map_err(io_err)?;
    for (kind, tag) in [(Kind::Ps4, "ps4"), (Kind::Ps5, "ps5"), (Kind::XboxBluetooth, "xbox")] {
        for sc in Scenario::ALL {
            let samples = scenario::reports(kind, sc, 2500, 250, 1);
            let base = format!("{tag}-{}", sc.name());
            let f = File::create(dir.join(format!("{base}.hidrec"))).map_err(io_err)?;
            record::write_all(BufWriter::new(f), kind, &samples).map_err(io_err)?;
            std::fs::write(dir.join(format!("{base}.bin")), record::to_firmware_blob(&samples)).map_err(io_err)?;
            println!("{base}: {} reports", samples.len());
        }
    }
    // PS4 via Bluetooth (relatórios de 78 bytes com CRC): o caminho de decodificação mais caro.
    let samples = ps4_bt_samples(Scenario::Mixed, 2500, 250, 1);
    let f = File::create(dir.join("ps4bt-mixed.hidrec")).map_err(io_err)?;
    record::write_all(BufWriter::new(f), Kind::Ps4, &samples).map_err(io_err)?;
    std::fs::write(dir.join("ps4bt-mixed.bin"), record::to_firmware_blob(&samples)).map_err(io_err)?;
    println!("ps4bt-mixed: {} reports", samples.len());
    Ok(())
}

/// `hidctl blob ENTRADA.hidrec SAIDA.bin`: converte uma gravação no formato compacto do firmware.
fn blob(a: &mut Args) -> Res<()> {
    let (inp, out) = (a.positional()?, a.positional()?);
    a.done()?;
    let mut rd = Reader::new(BufReader::new(File::open(&inp).map_err(io_err)?)).map_err(io_err)?;
    let mut samples = vec![];
    while let Some(s) = rd.next().map_err(io_err)? { samples.push(s); }
    std::fs::write(&out, record::to_firmware_blob(&samples)).map_err(io_err)?;
    println!("{} reports -> {out}", samples.len());
    Ok(())
}

/// Resume um estado em uma linha de texto legível.
fn describe(s: &ControllerState) -> String {
    let mut b = String::new();
    for (n, m) in Buttons::NAMES { if s.buttons.0 & m != 0 { b.push_str(n); b.push(' '); } }
    format!(
        "L({:6},{:6}) R({:6},{:6}) LT={:5} RT={:5} hat={:?} [{}]",
        s.lx, s.ly, s.rx, s.ry, s.lt, s.rt, s.hat, b.trim_end()
    )
}

/// Imprime e esvazia a fila de eventos (`+ botão` = pressionado, `- botão` = solto).
fn print_events(t_ns: u64, q: &mut hid_core::EventQueue) {
    while let Some(e) = q.pop() {
        let t = t_ns as f64 / 1e6;
        match e {
            Event::ButtonDown(m) => println!("{t:10.3} ms  + {}", Buttons::NAMES.iter().find(|n| n.1 == m).map_or("?", |n| n.0)),
            Event::ButtonUp(m) => println!("{t:10.3} ms  - {}", Buttons::NAMES.iter().find(|n| n.1 == m).map_or("?", |n| n.0)),
            Event::Hat(h) => println!("{t:10.3} ms  hat {h:?}"),
            Event::Axis(i, v) => println!("{t:10.3} ms  axis {} = {v}", ["lx", "ly", "rx", "ry", "lt", "rt"][i as usize]),
        }
    }
}

/// Imprime o resumo da execução (quantidade de relatórios, erros, taxa e hash do estado) no stderr.
fn print_stats(st: &Stats) {
    eprintln!(
        "--\nsamples {}  decoded {}  errors {} (crc {}, id {}, short {})  events {} (dropped {})  {:.1} Hz over {:.2}s",
        st.samples, st.decoded, st.errors, st.bad_checksum, st.unknown_id, st.too_short, st.events, st.dropped_events, st.rate_hz(), st.duration_s()
    );
    eprintln!("last: {}", describe(&st.last_state));
    eprintln!("state hash: {:016x}", st.state_hash);
}

/// `hidctl replay ARQUIVO`: reproduz uma gravação pelo decodificador. Falha (código de saída 1)
/// se algum relatório não puder ser decodificado, o que o torna útil como teste automático.
fn replay(a: &mut Args) -> Res<()> {
    let path = a.positional()?;
    let print = a.flag("--print");
    a.done()?;
    let mut rd = Reader::new(BufReader::new(File::open(&path).map_err(io_err)?)).map_err(io_err)?;
    let mut dec = AnyDecoder::new(rd.kind);
    let st = run(&mut rd, &mut dec, 0, |t, _, q| if print { print_events(t, q) }).map_err(io_err)?;
    print_stats(&st);
    if st.errors > 0 { return Err(format!("{} reports failed to decode", st.errors)); }
    Ok(())
}

/// `hidctl watch`: lê um controle ao vivo e imprime o estado (ou só as mudanças, com `--changes`).
fn watch(a: &mut Args) -> Res<()> {
    let evdev = a.opt("--evdev")?;
    let hidraw = a.opt("--hidraw")?;
    let kind = a.kind()?;
    let secs: Option<u64> = a.opt("--secs")?.map(|s| s.parse().map_err(|_| "bad --secs".to_string())).transpose()?;
    let idle: u64 = a.num("--idle", 5)?;
    let changes = a.flag("--changes");
    a.done()?;
    let run_for = secs.map(Duration::from_secs);
    let idle = Duration::from_secs(idle);

    let mut src: Box<dyn Source> = match (evdev, hidraw) {
        (Some(p), None) => Box::new(EvdevSource::open(&p, run_for, idle).map_err(|e| format!("{p}: {e}"))?),
        (None, Some(p)) => Box::new(HidrawSource::open(&p, run_for, idle).map_err(|e| format!("{p}: {e}"))?),
        _ => return Err("give exactly one of --evdev / --hidraw".into()),
    };
    // O evdev já entrega estados prontos; o decodificador só é usado para relatórios hidraw crus.
    let mut dec = AnyDecoder::new(kind.unwrap_or(Kind::Ps4));
    eprintln!("watching (Ctrl-C to stop)...");
    let st = run(&mut *src, &mut dec, 256, |t, s, q| {
        if changes { print_events(t, q) } else { println!("{:10.3} ms  {}", t as f64 / 1e6, describe(s)); }
    }).map_err(io_err)?;
    print_stats(&st);
    Ok(())
}

/// `hidctl bench`: coleta de latência do DualSense (veja `bench.rs`).
fn bench_cmd(a: &mut Args) -> Res<()> {
    let hidraw = a.opt("--hidraw")?.ok_or("--hidraw required")?;
    let out = a.opt("--out")?.ok_or("--out required")?;
    let secs: u64 = a.num("--secs", 50)?;
    a.done()?;
    bench::bench(&hidraw, secs, &out)
}

/// `hidctl record`: grava, de um controle real via hidraw, uma sessão em `.hidrec`.
/// Mexa nos analógicos e aperte tudo durante a gravação para cobrir o máximo de casos.
fn record_cmd(a: &mut Args) -> Res<()> {
    let hidraw = a.opt("--hidraw")?.ok_or("--hidraw required")?;
    let kind = a.kind()?.ok_or("--kind required")?;
    let out = a.opt("--out")?.ok_or("--out required")?;
    let secs: u64 = a.num("--secs", 10)?;
    a.done()?;
    let mut src = HidrawSource::open(&hidraw, Some(Duration::from_secs(secs)), Duration::from_secs(5)).map_err(io_err)?;
    let mut w = record::Writer::new(BufWriter::new(File::create(&out).map_err(io_err)?), kind).map_err(io_err)?;
    let mut n = 0u64;
    eprintln!("recording {secs}s from {hidraw}: move the sticks, press everything...");
    while let Some(Sample { t_ns, payload }) = src.next().map_err(io_err)? {
        if let Payload::Report(r) = payload { w.write_report(t_ns, &r).map_err(io_err)?; n += 1; }
    }
    w.finish().map_err(io_err)?.flush().map_err(io_err)?;
    println!("recorded {n} reports to {out}");
    let _ = Path::new(&out);
    Ok(())
}

/// `hidctl sim-report`: lê a saída da simulação bare-metal e imprime o relatório de latência e
/// uso de CPU (veja `simreport.rs`).
fn sim_report(a: &mut Args) -> Res<()> {
    let fixtures_dir = PathBuf::from(a.opt("--fixtures")?.unwrap_or_else(|| "fixtures".into()));
    let clocks = a.opt("--clock")?.unwrap_or_else(|| "48,133,400".into());
    let clocks_mhz = clocks.split(',').map(|c| c.trim().parse::<f64>().map_err(|_| format!("bad clock {c}"))).collect::<Res<Vec<_>>>()?;
    let cpi: f64 = a.num("--cpi", 1.0)?;
    let irq_instr: f64 = a.num("--irq-instr", 50.0)?;
    let rate_override = a.opt("--rate")?.map(|r| r.parse::<f64>().map_err(|_| "bad --rate".to_string())).transpose()?;
    let input = if a.0.is_empty() { "-".to_string() } else { a.positional()? };
    a.done()?;
    let opts = simreport::Opts { clocks_mhz, cpi, irq_instr, rate_override, fixtures_dir };
    if input == "-" {
        simreport::report(io::stdin().lock(), &opts)
    } else {
        simreport::report(File::open(&input).map_err(io_err)?, &opts)
    }
}
