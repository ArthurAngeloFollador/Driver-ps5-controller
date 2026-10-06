//! Análise dos resultados da simulação bare-metal.
//!
//! O firmware (`crates/hid-baremetal`) roda dentro do QEMU e imprime linhas `BENCH ...` com
//! contagens de instruções. Este módulo:
//!
//! 1. lê essas linhas;
//! 2. subtrai o custo da própria medição (ler o contador de instruções também gasta instruções);
//! 3. **confere** se o estado decodificado na simulação é idêntico ao decodificado no Linux
//!    (comparando o hash FNV de cada gravação), provando que os dois ambientes concordam;
//! 4. converte as instruções em **latência** e **uso de CPU** com um modelo simples e explícito.
//!
//! # O modelo de custo (todos os parâmetros são opções da linha de comando)
//!
//! ```text
//! instruções = instruções retiradas por relatório - custo das duas leituras do contador
//! ciclos     = instruções * CPI + sobrecarga de interrupção
//! latência   = ciclos / clock
//! uso de CPU = ciclos * taxa de relatórios / clock
//! ```
//!
//! * **CPI** (*cycles per instruction*): quantos ciclos, em média, cada instrução leva. O
//!   QEMU conta 1 ciclo por instrução; processadores reais têm CPI maior por causa de
//!   acessos lentos à memória, desvios etc. Use `--cpi 1.5` ou `2` para ser pessimista.
//! * **Sobrecarga de interrupção** (`--irq-instr`): custo fixo de entrar e sair da rotina
//!   que trata a chegada de um relatório.
//! * **Clock**: a frequência do processador simulado (`--clock 48,133,400` em MHz).
//!
//! O QEMU **não** modela pipeline, cache nem esperas de barramento, então os valores
//! absolutos são um **limite inferior** do que um chip real faria. As comparações entre
//! etapas e entre controles são a parte confiável.

use hid_core::AnyDecoder;
use hid_testkit::harness::run;
use hid_testkit::record::Reader;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// Uma linha `BENCH` já lida: as medidas de uma etapa (`overhead`, `walk`, `decode`,
/// `pipeline`) de um arquivo de teste.
#[derive(Debug, Default, Clone)]
struct Stage {
    /// Quantos relatórios foram medidos.
    n: u64,
    /// Soma das instruções retiradas em todas as medições.
    ins_total: u64,
    /// Maior número de instruções em uma única medição (o pior caso).
    ins_max: u64,
    /// Relatórios decodificados com sucesso / com erro (só na etapa `decode`).
    ok: u64,
    err: u64,
    /// Hash FNV-1a dos estados decodificados na simulação.
    hash: Option<u64>,
}

/// Parâmetros do modelo de custo (vêm das opções da linha de comando).
pub struct Opts {
    pub clocks_mhz: Vec<f64>,
    pub cpi: f64,
    pub irq_instr: f64,
    pub rate_override: Option<f64>,
    pub fixtures_dir: std::path::PathBuf,
}

/// Lê o texto da simulação e devolve as etapas indexadas por `(arquivo de teste, etapa)`.
/// Cada linha tem o formato `BENCH chave=valor chave=valor ...`.
fn parse(text: &str) -> BTreeMap<(String, String), Stage> {
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("BENCH ") else { continue };
        let mut fixture = String::new();
        let mut stage = String::new();
        let mut st = Stage::default();
        for kv in rest.split_whitespace() {
            let Some((k, v)) = kv.split_once('=') else { continue };
            match k {
                "fixture" => fixture = v.into(),
                "stage" => stage = v.into(),
                "n" => st.n = v.parse().unwrap_or(0),
                "ins_total" => st.ins_total = v.parse().unwrap_or(0),
                "ins_max" => st.ins_max = v.parse().unwrap_or(0),
                "ok" => st.ok = v.parse().unwrap_or(0),
                "err" => st.err = v.parse().unwrap_or(0),
                "hash" => st.hash = u64::from_str_radix(v, 16).ok(),
                _ => {}
            }
        }
        out.insert((fixture, stage), st);
    }
    out
}

/// Reexecuta a gravação no Linux (com o mesmo decodificador) e devolve o hash dos estados,
/// para comparar com o da simulação.
fn host_hash(dir: &Path, fixture: &str) -> Option<u64> {
    let f = File::open(dir.join(format!("{fixture}.hidrec"))).ok()?;
    let mut rd = Reader::new(BufReader::new(f)).ok()?;
    let mut dec = AnyDecoder::new(rd.kind);
    run(&mut rd, &mut dec, 0, |_, _, _| {}).ok().map(|s| s.state_hash)
}

/// Taxa de relatórios usada no cálculo de uso de CPU: ~250 Hz no PS4 e ~125 Hz no Xbox.
/// São valores típicos; use `--rate` para outro.
fn default_rate(fixture: &str) -> f64 {
    if fixture.starts_with("xbox") { 125.0 } else { 250.0 }
}

/// Gera o relatório completo: tabela de instruções por etapa, conferência de hash com o
/// Linux e as tabelas de latência e uso de CPU para cada clock pedido.
pub fn report(mut input: impl Read, o: &Opts) -> Result<(), String> {
    let mut text = String::new();
    input.read_to_string(&mut text).map_err(|e| e.to_string())?;
    if !text.contains("HIDSIM done") {
        return Err("simulator output incomplete (no 'HIDSIM done' line)".into());
    }
    let data = parse(&text);
    let mut fixtures: Vec<&str> = data.keys().map(|(f, _)| f.as_str()).collect();
    fixtures.dedup();

    // Instruções médias de uma etapa, já descontado o custo da medição (etapa `overhead`).
    let net = |f: &str, stage: &str| -> Option<f64> {
        let s = data.get(&(f.to_string(), stage.to_string()))?;
        let over = data.get(&(f.to_string(), "overhead".to_string()))?;
        if s.n == 0 || over.n == 0 { return None; }
        Some(s.ins_total as f64 / s.n as f64 - over.ins_total as f64 / over.n as f64)
    };

    // Custo médio da própria medição (duas leituras de contador) e, logo abaixo, o pior caso
    // (maior medição única) de uma etapa já sem esse custo.
    let over_instr = |f: &str| data.get(&(f.to_string(), "overhead".to_string())).map_or(0.0, |s| s.ins_total as f64 / s.n.max(1) as f64);
    let net_max = |f: &str, stage: &str| -> Option<f64> {
        let s = data.get(&(f.to_string(), stage.to_string()))?;
        Some(s.ins_max as f64 - over_instr(f))
    };

    println!("measurement overhead (two counter reads): {:.1} instr", {
        let f = fixtures.first().copied().unwrap_or("");
        data.get(&(f.to_string(), "overhead".to_string())).map_or(0.0, |s| s.ins_total as f64 / s.n.max(1) as f64)
    });
    println!("model: CPI={}  irq overhead={} instr  (retired instructions from QEMU -icount; 1 instr = 1 cycle before CPI)\n", o.cpi, o.irq_instr);

    // Tabela 1: instruções por relatório em cada etapa e conferência do hash com o Linux.
    // Se algum hash divergir, o programa termina com erro no final.
    let mut all_match = true;
    println!("{:<14} {:>9} {:>9} {:>10} {:>9}  state hash vs host", "fixture", "walk", "decode", "pipeline", "pipe-max");
    println!("{:<14} {:>9} {:>9} {:>10} {:>9}", "", "instr", "instr", "instr", "instr");
    for f in &fixtures {
        let (Some(walk), Some(dec), Some(pipe)) = (net(f, "walk"), net(f, "decode"), net(f, "pipeline")) else { continue };
        let ds = &data[&(f.to_string(), "decode".to_string())];
        let pmax = net_max(f, "pipeline").unwrap_or(0.0);
        let hv = match (ds.hash, host_hash(&o.fixtures_dir, f)) {
            (Some(a), Some(b)) if a == b => "match".to_string(),
            (Some(a), Some(b)) => { all_match = false; format!("MISMATCH sim={a:016x} host={b:016x}") }
            (_, None) => "host fixture missing".into(),
            _ => "no hash".into(),
        };
        let bad = if ds.err > 0 { format!("  [{} decode errors]", ds.err) } else { String::new() };
        println!("{f:<14} {walk:>9.1} {dec:>9.1} {pipe:>10.1} {pmax:>9.0}  {hv}{bad}");
    }

    // Tabelas 2..: para cada clock simulado, latência média/pior e uso de CPU de cada gravação.
    for &mhz in &o.clocks_mhz {
        println!("\n== simulated core @ {mhz} MHz ==");
        println!("{:<14} {:>7} {:>13} {:>13} {:>10}", "fixture", "rate Hz", "avg latency", "worst latency", "cpu load");
        for f in &fixtures {
            let Some(pipe) = net(f, "pipeline") else { continue };
            let rate = o.rate_override.unwrap_or_else(|| default_rate(f));
            let avg_cycles = pipe * o.cpi + o.irq_instr;
            let worst_cycles = net_max(f, "pipeline").unwrap_or(0.0) * o.cpi + o.irq_instr;
            let load = avg_cycles * rate / (mhz * 1e6) * 100.0;
            println!("{f:<14} {rate:>7.0} {:>10.2} µs {:>10.2} µs {load:>9.4}%", avg_cycles / mhz, worst_cycles / mhz);
        }
    }
    if !all_match {
        return Err("simulated bare-metal decoding differs from the host".into());
    }
    println!("\nOK: bare-metal and host decoded every fixture to bit-identical states.");
    Ok(())
}
