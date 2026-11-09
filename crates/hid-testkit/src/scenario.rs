//! Cenários sintéticos: comportamento de jogador "de mentira", mas determinístico.
//!
//! Sem um controle físico na mão, precisamos de entradas realistas para testar e medir.
//! Aqui geramos uma sequência de [`ControllerState`] (analógicos em círculo, botões sendo
//! martelados, gatilhos subindo e descendo...) e a convertemos em **bytes no formato real
//! de cada controle**, usando as funções `encode` do `hid-core`. Esses bytes alimentam o
//! mesmo decodificador que lerá o controle de verdade.

use crate::rng::Rng;
use crate::{Payload, Sample};
use hid_core::state::{Buttons, ControllerState, Hat};
use hid_core::{Kind, ps4, ps5, xbox};

/// Os tipos de comportamento disponíveis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    /// Nada pressionado, analógicos parados (o caso mais barato de processar).
    Idle,
    /// Analógico esquerdo gira em círculos e o direito gira no sentido contrário.
    Sweep,
    /// Botões e direcional apertados aleatoriamente, analógicos parados.
    Mash,
    /// Gatilhos subindo e descendo.
    Triggers,
    /// Tudo isso junto, mais ruído (o pior caso realista).
    Mixed,
}

impl Scenario {
    /// Lista de todos os cenários (usada para gerar o conjunto padrão de arquivos de teste).
    pub const ALL: [Scenario; 5] =
        [Scenario::Idle, Scenario::Sweep, Scenario::Mash, Scenario::Triggers, Scenario::Mixed];

    /// Nome usado na linha de comando e nos nomes de arquivo.
    pub fn name(self) -> &'static str {
        match self {
            Scenario::Idle => "idle",
            Scenario::Sweep => "sweep",
            Scenario::Mash => "mash",
            Scenario::Triggers => "triggers",
            Scenario::Mixed => "mixed",
        }
    }

    /// Converte o nome digitado em um cenário.
    pub fn parse(s: &str) -> Option<Scenario> {
        Scenario::ALL.iter().copied().find(|x| x.name() == s)
    }
}

/// Gera `n` estados consecutivos. É uma função pura de `(cenário, n, semente)`: chamar
/// duas vezes com os mesmos argumentos dá exatamente o mesmo resultado.
pub fn states(scenario: Scenario, n: usize, seed: u64) -> Vec<ControllerState> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::with_capacity(n);
    let mut s = ControllerState::default();
    for i in 0..n {
        // Tempo simulado em segundos, supondo 250 relatórios por segundo.
        let t = i as f32 / 250.0;
        match scenario {
            Scenario::Idle => {}
            Scenario::Sweep => sweep(&mut s, t),
            Scenario::Mash => mash(&mut s, &mut rng),
            Scenario::Triggers => triggers(&mut s, t),
            Scenario::Mixed => {
                sweep(&mut s, t);
                triggers(&mut s, t * 0.7);
                mash(&mut s, &mut rng);
                // Um pequeno tremor no analógico, como uma mão real.
                s.lx = s.lx.saturating_add(rng.below(64) as i16 - 32);
            }
        }
        // Carimbo de tempo simulado: ~4 ms entre relatórios, em unidades de 5,33 µs.
        s.device_time = (i as u32).wrapping_mul(750);
        out.push(s);
    }
    out
}

/// Move os analógicos em círculos (seno e cosseno), a 0,5 volta por segundo.
fn sweep(s: &mut ControllerState, t: f32) {
    let a = t * core::f32::consts::TAU * 0.5;
    s.lx = (a.cos() * 30000.0) as i16;
    s.ly = (a.sin() * 30000.0) as i16;
    s.rx = (-a.cos() * 20000.0) as i16;
    s.ry = (a.sin() * 20000.0) as i16;
}

/// Alterna botões e direcional ao acaso: ~15% de chance por relatório de inverter um botão
/// e ~8% de mudar o direcional.
fn mash(s: &mut ControllerState, rng: &mut Rng) {
    const MASH: [u32; 14] = [
        Buttons::SOUTH, Buttons::EAST, Buttons::WEST, Buttons::NORTH, Buttons::L1, Buttons::R1,
        Buttons::SELECT, Buttons::START, Buttons::L3, Buttons::R3, Buttons::GUIDE,
        Buttons::L2, Buttons::R2, Buttons::TOUCHPAD,
    ];
    if rng.chance(150) {
        let m = MASH[rng.below(MASH.len() as u32) as usize];
        // XOR inverte o bit: pressionado vira solto e vice-versa.
        s.buttons.0 ^= m;
    }
    if rng.chance(80) {
        s.hat = Hat::from_cw1(rng.below(9) as u8);
    }
}

/// Gatilhos oscilando em oposição: quando um sobe, o outro desce.
fn triggers(s: &mut ControllerState, t: f32) {
    let v = (t * core::f32::consts::TAU * 0.25).sin() * 0.5 + 0.5;
    s.lt = (v * 65535.0) as u16;
    s.rt = ((1.0 - v) * 65535.0) as u16;
}

/// Ajusta um estado ao que o formato de bytes do controle consegue representar.
///
/// O PS4 guarda cada analógico em 8 bits, então valores muito próximos viram o mesmo
/// byte (há perda de precisão). Esta função aplica essa perda, de modo que
/// `decodificar(codificar(x)) == quantizar(x)` valha **exatamente**, e os testes possam
/// comparar sem tolerância.
pub fn quantise(kind: Kind, s: &ControllerState) -> ControllerState {
    let mut buf = [0u8; ps4::BT_REPORT_LEN];
    let mut out = ControllerState::default();
    let mut dec = hid_core::AnyDecoder::new(kind);
    let n = encode(kind, s, 0, &mut buf);
    hid_core::ReportDecoder::decode(&mut dec, &buf[..n], &mut out).expect("encoder output decodes");
    out
}

/// Converte um estado em um relatório do `kind` escolhido e devolve o tamanho em bytes.
/// O PS4 usa o relatório USB 0x01 (para Bluetooth, veja [`encode_ps4_bt`]).
pub fn encode(kind: Kind, s: &ControllerState, counter: u8, buf: &mut [u8; ps4::BT_REPORT_LEN]) -> usize {
    match kind {
        Kind::Ps4 => {
            let mut r = [0u8; ps4::USB_REPORT_LEN];
            ps4::encode_usb(s, counter, &mut r);
            buf[..r.len()].copy_from_slice(&r);
            r.len()
        }
        Kind::Ps5 => {
            let mut r = [0u8; ps5::USB_REPORT_LEN];
            ps5::encode_usb(s, counter, &mut r);
            buf[..r.len()].copy_from_slice(&r);
            r.len()
        }
        Kind::XboxBluetooth => {
            let mut r = [0u8; xbox::SERIES_LEN];
            xbox::encode(s, &mut r);
            buf[..r.len()].copy_from_slice(&r);
            r.len()
        }
    }
}

/// Converte um estado em um relatório **Bluetooth** do PS4 (ID 0x11, 78 bytes, com CRC).
pub fn encode_ps4_bt(s: &ControllerState, counter: u8) -> Vec<u8> {
    let mut r = [0u8; ps4::BT_REPORT_LEN];
    ps4::encode_bt(s, counter, &mut r);
    r.to_vec()
}

/// Transforma um cenário em relatórios com carimbo de tempo, a `rate_hz` relatórios por
/// segundo (ex.: 250 para um PS4 no USB).
pub fn reports(kind: Kind, scenario: Scenario, n: usize, rate_hz: u32, seed: u64) -> Vec<Sample> {
    let period_ns = 1_000_000_000u64 / rate_hz.max(1) as u64;
    states(scenario, n, seed)
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let mut buf = [0u8; ps4::BT_REPORT_LEN];
            let len = encode(kind, s, i as u8, &mut buf);
            Sample { t_ns: i as u64 * period_ns, payload: Payload::Report(buf[..len].to_vec()) }
        })
        .collect()
}
