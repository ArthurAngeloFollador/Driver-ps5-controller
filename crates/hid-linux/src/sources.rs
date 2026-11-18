//! Fontes ao vivo no Linux: lêem de um controle de verdade.
//!
//! Há dois caminhos para obter dados de um controle no Linux, e cada um tem usos diferentes:
//!
//! * **hidraw** (`/dev/hidraw*`): entrega os **bytes crus** dos relatórios HID, exatamente
//!   como o controle os enviou. É o caminho que exercita o nosso decodificador de verdade
//!   (e o usado com o PS4).
//! * **evdev** (`/dev/input/event*`): o kernel já interpretou o controle e entrega eventos
//!   do tipo "botão X mudou para 1". É o único caminho para um Xbox ligado por **USB**,
//!   que não é HID (veja `hid-core/src/xbox.rs`) e é tratado pelo driver `xpad`.
//!
//! # Sobre o `unsafe` deste arquivo
//!
//! O crate `hid-core` proíbe `unsafe`. Aqui ele aparece em poucos pontos, onde falamos
//! diretamente com o kernel pela biblioteca C (`libc`): `poll`, `ioctl` e a leitura de uma
//! struct binária do kernel. Cada uso tem um comentário explicando por que é seguro.

use hid_core::state::{Buttons, ControllerState, Hat};
use hid_testkit::{Payload, Sample, Source};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

/// Espera até haver dados para ler em `fd`, por no máximo `timeout`.
/// Devolve `true` se há dados e `false` se o tempo esgotou.
///
/// Usamos `poll` (chamada do sistema) para dormir sem gastar CPU enquanto o controle
/// não envia nada. Se um sinal interromper a espera (`EINTR`), tentamos de novo.
pub(crate) fn poll_readable(fd: RawFd, timeout: Duration) -> io::Result<bool> {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    loop {
        // SAFETY: `p` é uma struct válida, vive durante a chamada e passamos exatamente 1 elemento.
        let r = unsafe { libc::poll(&mut p, 1, ms) };
        if r >= 0 {
            return Ok(r > 0);
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

/// Relatórios HID crus direto do `/dev/hidraw*`.
///
/// O fluxo termina quando passa `run_for` desde o início, ou quando o controle fica
/// `idle` (parado) sem enviar nada por esse tempo.
pub struct HidrawSource {
    file: File,
    start: Instant,
    idle: Duration,
    deadline: Option<Instant>,
    buf: [u8; 4096],
}

impl HidrawSource {
    /// Abre o dispositivo (precisa de permissão; veja a regra de udev no README).
    /// `O_NONBLOCK` faz a leitura nunca travar: usamos `poll` para esperar dados.
    pub fn open(path: impl AsRef<Path>, run_for: Option<Duration>, idle: Duration) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        let start = Instant::now();
        Ok(HidrawSource { file, start, idle, deadline: run_for.map(|d| start + d), buf: [0; 4096] })
    }
}

impl Source for HidrawSource {
    fn next(&mut self) -> io::Result<Option<Sample>> {
        loop {
            // Quanto tempo ainda podemos esperar: o menor entre "ociosidade" e "prazo total".
            let now = Instant::now();
            let wait = match self.deadline {
                Some(d) if now >= d => return Ok(None),
                Some(d) => self.idle.min(d - now),
                None => self.idle,
            };
            if !poll_readable(self.file.as_raw_fd(), wait)? {
                // Tempo esgotado sem dados: encerra o fluxo (por prazo ou por ociosidade).
                return Ok(None);
            }
            // Cada `read` no hidraw devolve exatamente um relatório completo.
            match self.file.read(&mut self.buf) {
                Ok(0) => return Ok(None),
                Ok(n) => {
                    let t_ns = self.start.elapsed().as_nanos() as u64;
                    return Ok(Some(Sample { t_ns, payload: Payload::Report(self.buf[..n].to_vec()) }));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

// ---- evdev ----------------------------------------------------------------------------

// Tipos de evento do evdev (valores definidos pelo kernel em <linux/input-event-codes.h>).
const EV_SYN: u16 = 0x00; // "fim de um grupo de mudanças simultâneas"
const EV_KEY: u16 = 0x01; // botão
const EV_ABS: u16 = 0x03; // eixo absoluto (analógico, gatilho, direcional)

// Códigos dos eixos.
const ABS_X: u16 = 0x00; // analógico esquerdo, horizontal
const ABS_Y: u16 = 0x01; // analógico esquerdo, vertical
const ABS_Z: u16 = 0x02; // gatilho esquerdo
const ABS_RX: u16 = 0x03; // analógico direito, horizontal
const ABS_RY: u16 = 0x04; // analógico direito, vertical
const ABS_RZ: u16 = 0x05; // gatilho direito
const ABS_HAT0X: u16 = 0x10; // direcional, horizontal (-1, 0, +1)
const ABS_HAT0Y: u16 = 0x11; // direcional, vertical

/// Espelho da `struct input_event` do kernel (o formato binário lido de `/dev/input/event*`).
/// `#[repr(C)]` garante a mesma disposição de memória que a struct em C.
#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    tv_sec: libc::time_t,
    tv_usec: libc::suseconds_t,
    kind: u16,
    code: u16,
    value: i32,
}

/// Espelho da `struct input_absinfo`: faixa de valores de um eixo (mínimo, máximo...).
/// Precisamos dela porque cada controle usa uma escala diferente.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

/// Calcula o número do comando `ioctl` EVIOCGABS(abs), que pergunta ao kernel a faixa do eixo.
/// É a expansão manual da macro C `_IOR('E', 0x40 + abs, struct input_absinfo)`.
fn eviocgabs(abs: u16) -> libc::c_ulong {
    (2 << 30) | ((std::mem::size_of::<AbsInfo>() as libc::c_ulong) << 16) | (b'E' as libc::c_ulong) << 8 | (0x40 + abs as libc::c_ulong)
}

/// Traduz o código de botão do Linux para o nosso botão lógico.
///
/// Atenção a uma pegadinha histórica: no kernel, `BTN_X`/`BTN_Y` são os botões **rotulados**
/// X e Y do Xbox, que ficam fisicamente à esquerda (oeste) e em cima (norte).
fn button_for(code: u16) -> Option<u32> {
    Some(match code {
        0x130 => Buttons::SOUTH,   // BTN_A
        0x131 => Buttons::EAST,    // BTN_B
        0x133 => Buttons::WEST,    // BTN_X
        0x134 => Buttons::NORTH,   // BTN_Y
        0x136 => Buttons::L1,      // BTN_TL (ombro esquerdo)
        0x137 => Buttons::R1,      // BTN_TR (ombro direito)
        0x138 => Buttons::L2,      // BTN_TL2 (controles estilo PlayStation)
        0x139 => Buttons::R2,
        0x13a => Buttons::SELECT,  // BTN_SELECT (View)
        0x13b => Buttons::START,   // BTN_START (Menu)
        0x13c => Buttons::GUIDE,   // BTN_MODE (botão Xbox)
        0x13d => Buttons::L3,      // BTN_THUMBL
        0x13e => Buttons::R3,      // BTN_THUMBR
        167 => Buttons::SHARE,     // KEY_RECORD: botão Compartilhar do Xbox Series
        _ => return None,          // outros códigos (não mapeados) são ignorados
    })
}

/// Lê um gamepad via evdev (por exemplo, um Xbox no USB com o driver `xpad`) e entrega um
/// [`ControllerState`] por `SYN_REPORT`.
///
/// O evdev manda **mudanças pequenas** ("o eixo X foi para 1234") seguidas de um evento
/// `SYN_REPORT` que significa "terminei este grupo". Mantemos o estado atual e o
/// atualizamos a cada mudança, entregando uma amostra completa a cada `SYN_REPORT`.
pub struct EvdevSource {
    file: File,
    start: Instant,
    idle: Duration,
    deadline: Option<Instant>,
    state: ControllerState,
    /// Último valor dos dois eixos do direcional (o evdev os envia separados).
    hat: (i32, i32),
    /// Faixa de valores de cada eixo, perguntada ao kernel na abertura.
    abs: [AbsInfo; 0x12],
    /// Bytes lidos que ainda não formam um evento completo.
    pending: Vec<u8>,
}

impl EvdevSource {
    /// Abre `/dev/input/eventN` e consulta a faixa dos eixos.
    pub fn open(path: impl AsRef<Path>, run_for: Option<Duration>, idle: Duration) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        let mut abs = [AbsInfo::default(); 0x12];
        for code in [ABS_X, ABS_Y, ABS_Z, ABS_RX, ABS_RY, ABS_RZ, ABS_HAT0X, ABS_HAT0Y] {
            let mut info = AbsInfo::default();
            // SAFETY: `info` é uma `AbsInfo` com a mesma disposição da struct do kernel e o
            // comando EVIOCGABS escreve no máximo `size_of::<AbsInfo>()` bytes nela.
            let r = unsafe { libc::ioctl(file.as_raw_fd(), eviocgabs(code), &mut info) };
            if r == 0 {
                abs[code as usize] = info;
            }
        }
        // Parte dos valores atuais dos analógicos, para a primeira amostra não "mentir".
        let state = ControllerState {
            lx: scale_stick(&abs[0], abs[0].value),
            ly: scale_stick(&abs[1], abs[1].value),
            rx: scale_stick(&abs[3], abs[3].value),
            ry: scale_stick(&abs[4], abs[4].value),
            ..Default::default()
        };
        let start = Instant::now();
        Ok(EvdevSource {
            file, start, idle, deadline: run_for.map(|d| start + d), state, hat: (0, 0), abs, pending: Vec::new(),
        })
    }

    /// Aplica um evento ao estado. Devolve `true` se for um `SYN_REPORT` (fim do grupo).
    fn apply(&mut self, ev: &InputEvent) -> bool {
        match ev.kind {
            EV_KEY => {
                if let Some(m) = button_for(ev.code) {
                    // value != 0: pressionado (1) ou repetição (2); 0: solto.
                    if ev.value != 0 { self.state.buttons.0 |= m } else { self.state.buttons.0 &= !m }
                }
            }
            EV_ABS => {
                let info = self.abs.get(ev.code as usize).copied().unwrap_or_default();
                match ev.code {
                    ABS_X => self.state.lx = scale_stick(&info, ev.value),
                    ABS_Y => self.state.ly = scale_stick(&info, ev.value),
                    ABS_RX => self.state.rx = scale_stick(&info, ev.value),
                    ABS_RY => self.state.ry = scale_stick(&info, ev.value),
                    ABS_Z => self.state.lt = scale_trigger(&info, ev.value),
                    ABS_RZ => self.state.rt = scale_trigger(&info, ev.value),
                    ABS_HAT0X => { self.hat.0 = ev.value; self.state.hat = hat_from_xy(self.hat); }
                    ABS_HAT0Y => { self.hat.1 = ev.value; self.state.hat = hat_from_xy(self.hat); }
                    _ => {}
                }
            }
            EV_SYN => return ev.code == 0, // código 0 = SYN_REPORT
            _ => {}
        }
        false
    }
}

/// Reescala um analógico da faixa do dispositivo `[minimum, maximum]` para `i16` completo.
fn scale_stick(info: &AbsInfo, v: i32) -> i16 {
    let (lo, hi) = (info.minimum as i64, info.maximum as i64);
    if hi <= lo {
        // Faixa desconhecida: assume que o valor já está em escala de `i16`.
        return v.clamp(-32768, 32767) as i16;
    }
    // Mapeamento linear de [lo, hi] para toda a faixa de i16.
    ((v as i64 - lo) * 65535 / (hi - lo) - 32768).clamp(-32768, 32767) as i16
}

/// Reescala um gatilho da faixa do dispositivo (no Xbox, 0 a 1023) para `u16` (0 a 65535).
fn scale_trigger(info: &AbsInfo, v: i32) -> u16 {
    let (lo, hi) = (info.minimum as i64, info.maximum as i64);
    if hi <= lo {
        return v.clamp(0, 65535) as u16;
    }
    ((v as i64 - lo) * 65535 / (hi - lo)).clamp(0, 65535) as u16
}

/// Combina os dois eixos do direcional (cada um -1, 0 ou +1) em uma direção.
/// No evdev, Y negativo é "para cima" (norte).
fn hat_from_xy((x, y): (i32, i32)) -> Hat {
    match (x.signum(), y.signum()) {
        (0, -1) => Hat::N,
        (1, -1) => Hat::NE,
        (1, 0) => Hat::E,
        (1, 1) => Hat::SE,
        (0, 1) => Hat::S,
        (-1, 1) => Hat::SW,
        (-1, 0) => Hat::W,
        (-1, -1) => Hat::NW,
        _ => Hat::Neutral,
    }
}

impl Source for EvdevSource {
    fn next(&mut self) -> io::Result<Option<Sample>> {
        const SZ: usize = std::mem::size_of::<InputEvent>();
        loop {
            // Primeiro processa os eventos completos que já estão no buffer.
            while self.pending.len() >= SZ {
                // SAFETY: há pelo menos `SZ` bytes em `pending`, e `InputEvent` aceita
                // qualquer padrão de bits (só tem inteiros). `read_unaligned` evita
                // exigir alinhamento, que um `Vec<u8>` não garante.
                let ev: InputEvent = unsafe { std::ptr::read_unaligned(self.pending.as_ptr() as *const InputEvent) };
                self.pending.drain(..SZ);
                if self.apply(&ev) {
                    let t_ns = self.start.elapsed().as_nanos() as u64;
                    self.state.device_time = 0;
                    return Ok(Some(Sample { t_ns, payload: Payload::State(self.state) }));
                }
            }
            // Buffer vazio: espera o kernel entregar mais bytes (respeitando os prazos).
            let now = Instant::now();
            let wait = match self.deadline {
                Some(d) if now >= d => return Ok(None),
                Some(d) => self.idle.min(d - now),
                None => self.idle,
            };
            if !poll_readable(self.file.as_raw_fd(), wait)? {
                return Ok(None);
            }
            let mut buf = [0u8; SZ * 64];
            match self.file.read(&mut buf) {
                Ok(0) => return Ok(None),
                Ok(n) => self.pending.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

/// Nome legível de um nó evdev (`/dev/input/eventN`), lido do sysfs.
pub fn evdev_name(path: &Path) -> Option<String> {
    let n = path.file_name()?.to_str()?;
    std::fs::read_to_string(format!("/sys/class/input/{n}/device/name")).ok().map(|s| s.trim().to_string())
}
