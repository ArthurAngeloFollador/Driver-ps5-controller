//! Decodificador do **controle Xbox Series X|S** (e Xbox One S ou mais novo) via
//! **Bluetooth HID**, relatório de entrada 0x01.
//!
//! # Atenção: USB não é HID neste controle
//!
//! Conectado por cabo USB, o controle Xbox **não usa HID**: fala um protocolo próprio da
//! Microsoft (GIP/XInput), tratado no Linux pelo driver `xpad` do kernel. Por isso não
//! existe nó `/dev/hidraw` para ele no USB. Este decodificador é para o caminho
//! **Bluetooth**, que sim é HID. No Linux, controles Xbox ligados por USB são lidos via
//! `evdev` (veja o crate `hid-linux`).
//!
//! # Layout do relatório (16 bytes; 17 nos modelos com botão Share)
//!
//! Baseado no descritor de relatório usado pelos drivers `hid-microsoft` e `xpadneo` do
//! Linux:
//!
//! ```text
//! byte    conteúdo
//!  0       ID do relatório (0x01)
//!  1..=2   LX: analógico esquerdo X, 16 bits little-endian (centro 0x8000)
//!  3..=4   LY  (o eixo Y cresce para baixo)
//!  5..=6   RX: analógico direito X
//!  7..=8   RY
//!  9..=10  LT: gatilho esquerdo, só 10 bits usados (0 a 1023)
//! 11..=12  RT: gatilho direito, 10 bits
//! 13       direcional: 0 = nada, 1 a 8 no sentido horário a partir do norte
//! 14..=15  botões, 16 bits; o bit n corresponde ao "uso HID" n+1:
//!          A=bit0 B=bit1 X=bit3 Y=bit4 LB=bit6 RB=bit7
//!          View=bit10 Menu=bit11 Xbox=bit12 L3=bit13 R3=bit14
//! 16       bit0 = botão Share (apenas modelo Series; byte opcional)
//! ```
//!
//! Note que faltam alguns bits (2, 5, 8, 9): o descritor herda a numeração de botões do
//! Windows, que deixa "buracos".
//!
//! O layout foi escrito a partir das fontes públicas desses drivers e validado com
//! relatórios sintéticos, mas ainda **não** conferido com uma captura Bluetooth real.

use crate::state::{Buttons, ControllerState, Hat, axis_to_u16, axis_u16};
use crate::{DecodeError, ReportDecoder};

/// ID do relatório de entrada.
pub const REPORT_ID: u8 = 0x01;
/// Tamanho mínimo aceito (modelos sem botão Share).
pub const MIN_LEN: usize = 16;
/// Tamanho do relatório dos modelos Series (com Share).
pub const SERIES_LEN: usize = 17;
/// Valor máximo de um gatilho no controle (10 bits).
pub const TRIGGER_MAX: u16 = 1023;

/// Tabela de conversão: `(posição do bit no relatório, botão lógico)`.
/// Usar uma tabela evita repetir 11 linhas quase iguais no decodificador e no gerador.
const BUTTON_MAP: [(u8, u32); 11] = [
    (0, Buttons::SOUTH),
    (1, Buttons::EAST),
    (3, Buttons::WEST),
    (4, Buttons::NORTH),
    (6, Buttons::L1),
    (7, Buttons::R1),
    (10, Buttons::SELECT),
    (11, Buttons::START),
    (12, Buttons::GUIDE),
    (13, Buttons::L3),
    (14, Buttons::R3),
];

/// Decodificador do Xbox via Bluetooth. Não tem estado interno, então é uma struct vazia.
#[derive(Debug, Clone, Copy, Default)]
pub struct XboxBtDecoder;

impl ReportDecoder for XboxBtDecoder {
    #[inline]
    fn decode(&mut self, r: &[u8], out: &mut ControllerState) -> Result<(), DecodeError> {
        // Validações: tem ao menos 1 byte, é o relatório certo e tem o tamanho mínimo.
        let id = *r.first().ok_or(DecodeError::TooShort { need: MIN_LEN, got: 0 })?;
        if id != REPORT_ID {
            return Err(DecodeError::UnknownReportId(id));
        }
        if r.len() < MIN_LEN {
            return Err(DecodeError::TooShort { need: MIN_LEN, got: r.len() });
        }
        // Lê um número de 16 bits little-endian a partir do índice `i`.
        let u16at = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);

        // Percorre a tabela: para cada botão, testa o bit correspondente no campo de botões.
        let wire = u16at(14) as u32;
        let mut b = 0u32;
        for &(bit, logical) in BUTTON_MAP.iter() {
            b |= ((wire >> bit) & 1) * logical;
        }
        // O 17º byte (se existir) carrega o botão Share.
        if r.len() >= SERIES_LEN {
            b |= (r[16] as u32 & 1) * Buttons::SHARE;
        }

        *out = ControllerState {
            buttons: Buttons(b),
            hat: Hat::from_cw1(r[13] & 0x0F),
            lx: axis_u16(u16at(1)),
            ly: axis_u16(u16at(3)),
            rx: axis_u16(u16at(5)),
            ry: axis_u16(u16at(7)),
            lt: scale_trigger(u16at(9)),
            rt: scale_trigger(u16at(11)),
            device_time: 0, // o Xbox não envia carimbo de tempo neste relatório
        };
        Ok(())
    }
}

/// Reescala um gatilho de 10 bits (0 a 1023) para 16 bits (0 a 65535).
/// A soma de 511 arredonda para o inteiro mais próximo em vez de truncar.
#[inline]
fn scale_trigger(raw: u16) -> u16 {
    // Os bits acima do 10º são apenas preenchimento, por isso `& 0x3FF`.
    let v = (raw & 0x3FF) as u32;
    ((v * 65535 + 511) / 1023) as u16
}

/// Gera um relatório de 17 bytes a partir de um estado (o inverso do decodificador).
/// Usado nos testes e nos geradores de cenários.
pub fn encode(s: &ControllerState, out: &mut [u8; SERIES_LEN]) {
    *out = [0; SERIES_LEN];
    out[0] = REPORT_ID;
    out[1..3].copy_from_slice(&axis_to_u16(s.lx).to_le_bytes());
    out[3..5].copy_from_slice(&axis_to_u16(s.ly).to_le_bytes());
    out[5..7].copy_from_slice(&axis_to_u16(s.rx).to_le_bytes());
    out[7..9].copy_from_slice(&axis_to_u16(s.ry).to_le_bytes());
    out[9..11].copy_from_slice(&unscale_trigger(s.lt).to_le_bytes());
    out[11..13].copy_from_slice(&unscale_trigger(s.rt).to_le_bytes());
    out[13] = s.hat.to_cw1();
    let mut wire = 0u16;
    for &(bit, logical) in BUTTON_MAP.iter() {
        if s.buttons.0 & logical != 0 {
            wire |= 1 << bit;
        }
    }
    out[14..16].copy_from_slice(&wire.to_le_bytes());
    out[16] = (s.buttons.0 & Buttons::SHARE != 0) as u8;
}

/// Inverso de [`scale_trigger`]: 16 bits para os 10 bits do controle.
#[inline]
fn unscale_trigger(v: u16) -> u16 {
    ((v as u32 * 1023 + 32767) / 65535) as u16
}
