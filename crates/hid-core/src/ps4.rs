//! Decodificador do **DualShock 4** (controle do PlayStation 4, fabricante Sony).
//!
//! # Como identificar o aparelho
//!
//! No USB, todo dispositivo tem um par de números: fabricante (*Vendor ID*, VID) e produto
//! (*Product ID*, PID). A Sony é `054C`; o DualShock 4 aparece como PID `05C4` (modelo
//! original) ou `09CC` (modelo revisado). `lsusb` ou `hidctl list` mostram esses valores.
//!
//! # Relatório de entrada USB (ID 0x01, 64 bytes)
//!
//! É o pacote que o controle envia ~250 vezes por segundo. Os bytes que nos interessam:
//!
//! ```text
//! byte   conteúdo
//!  0      ID do relatório (sempre 0x01 no USB)
//!  1..=4  LX LY RX RY: analógicos esquerdo (X,Y) e direito (X,Y), 1 byte cada;
//!         0x80 = centro, 0x00 = esquerda/cima, 0xFF = direita/baixo
//!  5      nibble baixo (bits 0-3): direcional (0=N, 1=NE, 2=E ... 7=NO; 8 = nada)
//!         nibble alto  (bits 4-7): Quadrado 0x10, Cruz 0x20, Círculo 0x40, Triângulo 0x80
//!  6      bit0 L1, bit1 R1, bit2 L2, bit3 R2, bit4 Share, bit5 Options, bit6 L3, bit7 R3
//!  7      bit0 botão PS, bit1 clique do touchpad, bits 2-7: contador de relatórios
//!  8, 9   L2 e R2 analógicos (0 = solto, 255 = apertado), 1 byte cada
//! 10..=11 carimbo de tempo, 16 bits little-endian, em unidades de ~5,33 µs
//! ```
//!
//! "Little-endian" significa que o byte menos significativo vem primeiro: os bytes
//! `34 12` formam o número `0x1234`.
//!
//! # Relatório Bluetooth (ID 0x11, 78 bytes)
//!
//! Traz os mesmos dados, só que **deslocados 2 bytes** para a frente (`[0x11, flags, ?,
//! <os bytes 1.. do formato USB>]`), e termina com um **CRC-32** de 4 bytes calculado
//! sobre `0xA1` seguido dos primeiros 74 bytes do relatório. Se o CRC não bater, o pacote
//! foi corrompido no ar e é rejeitado.
//!
//! Estes layouts foram escritos a partir da documentação pública (drivers do Linux e da
//! comunidade) e validados com relatórios sintéticos; falta confrontá-los com uma captura
//! real do seu controle (`hidctl record`).

use crate::state::{Buttons, ControllerState, Hat, axis_to_u8, axis_u8};
use crate::{DecodeError, ReportDecoder, crc32};

/// ID do relatório de entrada via USB.
pub const USB_REPORT_ID: u8 = 0x01;
/// Tamanho do relatório USB, em bytes.
pub const USB_REPORT_LEN: usize = 64;
/// ID do relatório de entrada completo via Bluetooth.
pub const BT_REPORT_ID: u8 = 0x11;
/// Tamanho do relatório Bluetooth, em bytes (os 4 últimos são o CRC).
pub const BT_REPORT_LEN: usize = 78;
/// Byte de "semente" que entra no cálculo do CRC antes do relatório (cabeçalho DATA|INPUT
/// do protocolo Bluetooth HID).
const BT_CRC_SEED: u8 = 0xA1;
/// Quantos bytes o conteúdo útil está deslocado no relatório Bluetooth.
const BT_SHIFT: usize = 2;
/// Tamanho mínimo aceito para o relatório USB (o suficiente para ler até o carimbo de tempo).
const MIN_PAYLOAD: usize = 12;

/// Decodificador do DualShock 4.
#[derive(Debug, Clone, Copy)]
pub struct Ps4Decoder {
    /// Se `true`, confere o CRC dos relatórios Bluetooth. É barato de desligar para medir
    /// o custo do CRC separadamente nos benchmarks.
    pub verify_crc: bool,
}

impl Default for Ps4Decoder {
    fn default() -> Self {
        Ps4Decoder { verify_crc: true }
    }
}

impl ReportDecoder for Ps4Decoder {
    #[inline]
    fn decode(&mut self, report: &[u8], out: &mut ControllerState) -> Result<(), DecodeError> {
        // 1) O primeiro byte diz que tipo de relatório é. `first()` devolve `None` se o
        //    vetor estiver vazio, e `ok_or(...)?` transforma isso em erro em vez de pânico.
        let id = *report.first().ok_or(DecodeError::TooShort { need: 1, got: 0 })?;

        // 2) Conforme o ID, validamos o tamanho e descobrimos o deslocamento (`base`) do
        //    conteúdo útil: 0 no USB, 2 no Bluetooth.
        let base = match id {
            USB_REPORT_ID => {
                need(report, MIN_PAYLOAD)?;
                0
            }
            BT_REPORT_ID => {
                need(report, BT_REPORT_LEN)?;
                if self.verify_crc {
                    // O CRC que veio no pacote (últimos 4 bytes, little-endian)...
                    let want = u32::from_le_bytes([report[74], report[75], report[76], report[77]]);
                    // ...tem que ser igual ao que calculamos sobre `0xA1` + os 74 primeiros bytes.
                    let crc = !crc32::update(crc32::update(0xFFFF_FFFF, &[BT_CRC_SEED]), &report[..74]);
                    if crc != want {
                        return Err(DecodeError::BadChecksum);
                    }
                }
                BT_SHIFT
            }
            other => return Err(DecodeError::UnknownReportId(other)),
        };

        // `p` é o conteúdo útil: a partir daqui os índices valem para USB e Bluetooth.
        let p = &report[base..];

        let face = p[5]; // direcional + botões de ação
        let b6 = p[6]; // ombros, Share/Options, cliques dos analógicos
        let b7 = p[7]; // botão PS, touchpad, contador
        let mut b = 0u32;

        // Para cada botão: `(x >> n) & 1` traz o bit `n` para a posição 0 e descarta o
        // resto (resulta em 0 ou 1). Multiplicar pela máscara do botão lógico liga o bit
        // certo em `b` só se o botão estiver apertado. `|=` acumula os botões.

        // Botões de ação. Note o mapeamento por posição física: Quadrado=WEST,
        // Cruz=SOUTH, Círculo=EAST, Triângulo=NORTH.
        b |= ((face >> 5) & 1) as u32 * Buttons::SOUTH;
        b |= ((face >> 6) & 1) as u32 * Buttons::EAST;
        b |= ((face >> 4) & 1) as u32 * Buttons::WEST;
        b |= ((face >> 7) & 1) as u32 * Buttons::NORTH;
        // Ombros, gatilhos digitais, Share, Options e cliques dos analógicos.
        b |= (b6 & 1) as u32 * Buttons::L1;
        b |= ((b6 >> 1) & 1) as u32 * Buttons::R1;
        b |= ((b6 >> 2) & 1) as u32 * Buttons::L2;
        b |= ((b6 >> 3) & 1) as u32 * Buttons::R2;
        b |= ((b6 >> 4) & 1) as u32 * Buttons::SELECT;
        b |= ((b6 >> 5) & 1) as u32 * Buttons::START;
        b |= ((b6 >> 6) & 1) as u32 * Buttons::L3;
        b |= ((b6 >> 7) & 1) as u32 * Buttons::R3;
        // Botão PS e clique do touchpad.
        b |= (b7 & 1) as u32 * Buttons::GUIDE;
        b |= ((b7 >> 1) & 1) as u32 * Buttons::TOUCHPAD;

        // Só escrevemos em `out` no final, depois de tudo validado: se algo desse errado
        // acima, o estado anterior fica intacto.
        *out = ControllerState {
            buttons: Buttons(b),
            hat: Hat::from_cw8(face & 0x0F), // `& 0x0F` isola o nibble baixo
            lx: axis_u8(p[1]),
            ly: axis_u8(p[2]),
            rx: axis_u8(p[3]),
            ry: axis_u8(p[4]),
            // Gatilhos: 0..255 viram 0..65535 (255 * 257 = 65535).
            lt: p[8] as u16 * 257,
            rt: p[9] as u16 * 257,
            device_time: u16::from_le_bytes([p[10], p[11]]) as u32,
        };
        Ok(())
    }
}

/// Confere se o relatório tem bytes suficientes.
///
/// `payload_len` é o mínimo exigido para o formato USB; no Bluetooth o mínimo é sempre o
/// relatório completo (78 bytes), pois ele inclui o CRC.
#[inline]
fn need(report: &[u8], payload_len: usize) -> Result<(), DecodeError> {
    let want = if report[0] == BT_REPORT_ID { BT_REPORT_LEN } else { payload_len };
    if report.len() < want {
        Err(DecodeError::TooShort { need: want, got: report.len() })
    } else {
        Ok(())
    }
}

/// Gera um relatório USB 0x01 a partir de um estado (o inverso do decodificador).
///
/// Serve para os testes e geradores: criamos estados sintéticos, os transformamos em
/// bytes "como o controle faria" e verificamos que o decodificador os lê de volta.
/// `counter` é o contador de relatórios (6 bits).
pub fn encode_usb(s: &ControllerState, counter: u8, out: &mut [u8; USB_REPORT_LEN]) {
    *out = [0; USB_REPORT_LEN];
    out[0] = USB_REPORT_ID;
    fill_payload(s, counter, &mut out[..]);
}

/// Gera um relatório Bluetooth 0x11, inclusive com o CRC válido nos 4 últimos bytes.
pub fn encode_bt(s: &ControllerState, counter: u8, out: &mut [u8; BT_REPORT_LEN]) {
    *out = [0; BT_REPORT_LEN];
    out[0] = BT_REPORT_ID;
    out[1] = 0xC0;
    out[2] = 0x00;
    // O deslocamento faz o "byte 1" do formato USB cair no índice 3 do pacote Bluetooth.
    fill_payload(s, counter, &mut out[BT_SHIFT..]);
    let crc = !crc32::update(crc32::update(0xFFFF_FFFF, &[BT_CRC_SEED]), &out[..74]);
    out[74..78].copy_from_slice(&crc.to_le_bytes());
}

/// Escreve o conteúdo útil (bytes 1 a 11 do formato USB) em `p`. Compartilhado entre
/// [`encode_usb`] e [`encode_bt`].
fn fill_payload(s: &ControllerState, counter: u8, p: &mut [u8]) {
    p[1] = axis_to_u8(s.lx);
    p[2] = axis_to_u8(s.ly);
    p[3] = axis_to_u8(s.rx);
    p[4] = axis_to_u8(s.ry);
    let b = s.buttons.0;
    // `has(m)` vale 1 se o botão `m` está apertado e 0 caso contrário.
    let has = |m: u32| (b & m != 0) as u8;
    // Direcional no nibble baixo e botões de ação no alto (`<< n` leva o bit à posição n).
    p[5] = s.hat.to_cw8()
        | has(Buttons::WEST) << 4
        | has(Buttons::SOUTH) << 5
        | has(Buttons::EAST) << 6
        | has(Buttons::NORTH) << 7;
    p[6] = has(Buttons::L1)
        | has(Buttons::R1) << 1
        | has(Buttons::L2) << 2
        | has(Buttons::R2) << 3
        | has(Buttons::SELECT) << 4
        | has(Buttons::START) << 5
        | has(Buttons::L3) << 6
        | has(Buttons::R3) << 7;
    p[7] = has(Buttons::GUIDE) | has(Buttons::TOUCHPAD) << 1 | (counter & 0x3F) << 2;
    p[8] = (s.lt / 257) as u8;
    p[9] = (s.rt / 257) as u8;
    p[10..12].copy_from_slice(&(s.device_time as u16).to_le_bytes());
}
