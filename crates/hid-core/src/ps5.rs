//! Decodificador do **DualSense** (controle do PlayStation 5, fabricante Sony), via **USB**.
//!
//! # Como identificar o aparelho
//!
//! Fabricante (*Vendor ID*) `054C`; produto (*Product ID*) `0CE6` (DualSense) ou `0DF2`
//! (DualSense Edge). O controle expõe várias interfaces USB; a de botões é a de número 3
//! (classe HID), com um endpoint de interrupção de entrada de 64 bytes.
//!
//! # Relatório de entrada USB (ID 0x01, 64 bytes)
//!
//! Os offsets abaixo foram **confirmados com capturas reais** de um DualSense (hidraw, cabo
//! USB-C), apertando um controle por vez e vendo qual byte mudava:
//!
//! ```text
//! byte    conteúdo
//!  0       ID do relatório (sempre 0x01 no USB)
//!  1..=4   LX LY RX RY: analógicos; 0x80 = centro, 0x00 = esquerda/cima, 0xFF = direita/baixo
//!  5, 6    L2 e R2 analógicos (0 = solto, 255 = apertado)
//!  7       contador de relatórios (byte inteiro, volta a 0 depois de 255)
//!  8       nibble baixo: direcional (0=N ... 7=NO, 8 = nada)
//!          nibble alto: Quadrado 0x10, Cruz 0x20, Círculo 0x40, Triângulo 0x80
//!  9       bit0 L1, bit1 R1, bit2 L2, bit3 R2, bit4 Create, bit5 Options, bit6 L3, bit7 R3
//! 10       bit0 botão PS, bit1 clique do touchpad, bit2 mudo (não decodificado)
//! 28..=31  carimbo de tempo do controle, 32 bits little-endian, unidades de ~0,33 µs
//! ```
//!
//! Gyro, acelerômetro, touchpad e bateria (bytes 16 a 27 e 32 em diante) são ignorados.
//! O formato Bluetooth (ID 0x31, com CRC) **não** é tratado: o experimento usa só cabo.

use crate::state::{Buttons, ControllerState, Hat, axis_to_u8, axis_u8};
use crate::{DecodeError, ReportDecoder};

/// ID do relatório de entrada via USB.
pub const USB_REPORT_ID: u8 = 0x01;
/// Tamanho do relatório USB, em bytes.
pub const USB_REPORT_LEN: usize = 64;
/// Tamanho mínimo aceito (o suficiente para ler até o carimbo de tempo, bytes 28 a 31).
const MIN_LEN: usize = 32;

/// Decodificador do DualSense (USB).
#[derive(Debug, Clone, Copy, Default)]
pub struct Ps5Decoder;

impl ReportDecoder for Ps5Decoder {
    #[inline]
    fn decode(&mut self, report: &[u8], out: &mut ControllerState) -> Result<(), DecodeError> {
        // 1) O primeiro byte é o ID do relatório; vazio vira erro em vez de pânico.
        let id = *report.first().ok_or(DecodeError::TooShort { need: 1, got: 0 })?;
        if id != USB_REPORT_ID {
            return Err(DecodeError::UnknownReportId(id));
        }
        if report.len() < MIN_LEN {
            return Err(DecodeError::TooShort { need: MIN_LEN, got: report.len() });
        }

        let face = report[8]; // direcional + botões de ação
        let sh = report[9]; // ombros, Create/Options, cliques dos analógicos
        let sp = report[10]; // botão PS, touchpad
        let mut b = 0u32;

        // `((x >> n) & 1) as u32 * MASCARA` liga a máscara só se o bit `n` estiver ligado.
        b |= ((face >> 5) & 1) as u32 * Buttons::SOUTH;
        b |= ((face >> 6) & 1) as u32 * Buttons::EAST;
        b |= ((face >> 4) & 1) as u32 * Buttons::WEST;
        b |= ((face >> 7) & 1) as u32 * Buttons::NORTH;
        b |= (sh & 1) as u32 * Buttons::L1;
        b |= ((sh >> 1) & 1) as u32 * Buttons::R1;
        b |= ((sh >> 2) & 1) as u32 * Buttons::L2;
        b |= ((sh >> 3) & 1) as u32 * Buttons::R2;
        b |= ((sh >> 4) & 1) as u32 * Buttons::SELECT;
        b |= ((sh >> 5) & 1) as u32 * Buttons::START;
        b |= ((sh >> 6) & 1) as u32 * Buttons::L3;
        b |= ((sh >> 7) & 1) as u32 * Buttons::R3;
        b |= (sp & 1) as u32 * Buttons::GUIDE;
        b |= ((sp >> 1) & 1) as u32 * Buttons::TOUCHPAD;

        // Só escrevemos em `out` no final: se algo falhasse acima, o estado anterior fica intacto.
        *out = ControllerState {
            buttons: Buttons(b),
            hat: Hat::from_cw8(face & 0x0F),
            lx: axis_u8(report[1]),
            ly: axis_u8(report[2]),
            rx: axis_u8(report[3]),
            ry: axis_u8(report[4]),
            // Gatilhos: 0..255 viram 0..65535 (255 * 257 = 65535).
            lt: report[5] as u16 * 257,
            rt: report[6] as u16 * 257,
            device_time: u32::from_le_bytes([report[28], report[29], report[30], report[31]]),
        };
        Ok(())
    }
}

/// Contador de relatórios (byte 7) de um relatório já validado. Serve para detectar perda
/// ou duplicidade de pacotes (a diferença entre dois contadores seguidos deve ser 1).
#[inline]
pub fn sequence(report: &[u8]) -> Option<u8> {
    report.get(7).copied()
}

/// Gera um relatório USB 0x01 a partir de um estado (o inverso do decodificador).
/// Usado pelos testes e geradores; `counter` é o contador de relatórios (byte 7).
pub fn encode_usb(s: &ControllerState, counter: u8, out: &mut [u8; USB_REPORT_LEN]) {
    *out = [0; USB_REPORT_LEN];
    out[0] = USB_REPORT_ID;
    out[1] = axis_to_u8(s.lx);
    out[2] = axis_to_u8(s.ly);
    out[3] = axis_to_u8(s.rx);
    out[4] = axis_to_u8(s.ry);
    out[5] = (s.lt / 257) as u8;
    out[6] = (s.rt / 257) as u8;
    out[7] = counter;
    let b = s.buttons.0;
    let has = |m: u32| (b & m != 0) as u8;
    out[8] = s.hat.to_cw8()
        | has(Buttons::WEST) << 4
        | has(Buttons::SOUTH) << 5
        | has(Buttons::EAST) << 6
        | has(Buttons::NORTH) << 7;
    out[9] = has(Buttons::L1)
        | has(Buttons::R1) << 1
        | has(Buttons::L2) << 2
        | has(Buttons::R2) << 3
        | has(Buttons::SELECT) << 4
        | has(Buttons::START) << 5
        | has(Buttons::L3) << 6
        | has(Buttons::R3) << 7;
    out[10] = has(Buttons::GUIDE) | has(Buttons::TOUCHPAD) << 1;
    out[28..32].copy_from_slice(&s.device_time.to_le_bytes());
}
