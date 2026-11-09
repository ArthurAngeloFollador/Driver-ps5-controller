//! Testes do decodificador do DualSense com relatórios **reais** (capturados com
//! `cat /dev/hidrawN | xxd`, controle por cabo USB-C). Cada relatório tem 64 bytes.

use hid_core::state::{Buttons, ControllerState, Hat, axis_u8};
use hid_core::{DecodeError, ReportDecoder, ps5};

fn hex(s: &str) -> Vec<u8> {
    let s: String = s.split_whitespace().collect();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// Controle parado: nenhum botão, analógicos perto do centro, gatilhos soltos.
const IDLE: &str = "0180 8083 8400 0073 0800 0000 d3fc 574e d5ff bfff f9ff defd 2820 ad03 51f2 ad07 \
                    1180 0000 0080 0000 0000 0909 0000 0000 00f3 0bae 0714 0800 90ee ec91 d7e2 85a3";
/// Cruz (X) apertada.
const CROSS: &str = "0180 8083 8400 001a 2800 0000 7a13 584e 0000 fdff fcff 87fd 1c20 c203 c1c3 d30b \
                     1180 0000 0080 0000 0000 0909 0000 0000 006f d4d3 0b14 0800 9ec5 f7b0 0649 14d3";
/// Analógico esquerdo todo para a direita.
const STICK_RIGHT: &str = "01ff 8083 8400 00a0 0800 0000 0041 584e faff feff ffff 03ff 6d20 6b01 8ba8 2914 \
                           1180 0000 0080 0000 0000 0909 0000 0000 009b bd29 1414 0800 c392 8fde 2d6a a947";

#[test]
fn real_report_has_64_bytes() {
    for r in [IDLE, CROSS, STICK_RIGHT] {
        assert_eq!(hex(r).len(), ps5::USB_REPORT_LEN);
    }
}

#[test]
fn real_idle() {
    let mut s = ControllerState::default();
    ps5::Ps5Decoder.decode(&hex(IDLE), &mut s).unwrap();
    assert_eq!(s.buttons, Buttons(0));
    assert_eq!(s.hat, Hat::from_cw8(8));
    assert_eq!(s.lx, axis_u8(0x80));
    assert_eq!(s.ly, axis_u8(0x80));
    assert_eq!(s.rx, axis_u8(0x83));
    assert_eq!(s.ry, axis_u8(0x84));
    assert_eq!((s.lt, s.rt), (0, 0));
    assert_eq!(s.device_time, 0x07ad_f251);
    assert_eq!(ps5::sequence(&hex(IDLE)), Some(0x73));
}

#[test]
fn real_cross_pressed() {
    let mut s = ControllerState::default();
    ps5::Ps5Decoder.decode(&hex(CROSS), &mut s).unwrap();
    assert_eq!(s.buttons, Buttons(Buttons::SOUTH));
    assert_eq!(s.hat, Hat::from_cw8(8));
    assert_eq!(s.device_time, 0x0bd3_c3c1);
}

#[test]
fn real_stick_right() {
    let mut s = ControllerState::default();
    ps5::Ps5Decoder.decode(&hex(STICK_RIGHT), &mut s).unwrap();
    assert_eq!(s.lx, axis_u8(0xff));
    assert_eq!(s.ly, axis_u8(0x80));
    assert_eq!(s.buttons, Buttons(0));
}

#[test]
fn rejects_short_and_foreign_reports() {
    let mut s = ControllerState::default();
    assert_eq!(ps5::Ps5Decoder.decode(&[], &mut s), Err(DecodeError::TooShort { need: 1, got: 0 }));
    assert_eq!(ps5::Ps5Decoder.decode(&[0x01, 1, 2], &mut s), Err(DecodeError::TooShort { need: 32, got: 3 }));
    assert_eq!(ps5::Ps5Decoder.decode(&[0x31; 78], &mut s), Err(DecodeError::UnknownReportId(0x31)));
}
