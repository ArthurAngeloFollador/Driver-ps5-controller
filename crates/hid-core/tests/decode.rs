use hid_core::state::{Buttons, ControllerState, Hat};
use hid_core::{AnyDecoder, DecodeError, Kind, ReportDecoder, crc32, diff, ps4, xbox, EventQueue, Event};

// Cada função marcada com `#[test]` é um teste: `cargo test` executa todas e mostra `ok` ou
// a falha. `assert_eq!(esperado, obtido)` falha mostrando os dois valores se forem diferentes.

/// O CRC-32 de "123456789" é um valor de referência conhecido no mundo todo: se bater, a
/// nossa tabela e o algoritmo estão corretos.
#[test]
fn crc32_check_value() {
    // O vetor de teste canônico do CRC-32.
    assert_eq!(crc32::crc32(b"123456789"), 0xCBF4_3926);
}

/// Monta **à mão** um relatório USB do PS4 com valores conhecidos e confere cada campo
/// decodificado. Este é o teste mais importante para aprender o formato: compare os bytes
/// abaixo com a tabela documentada em `src/ps4.rs`.
#[test]
fn ps4_known_usb_report() {
    // Relatório montado à mão: analógicos centrados, Cruz + R1 apertados, direcional = Leste,
    // L2 pela metade.
    let mut r = [0u8; 64];
    r[0] = 0x01;
    r[1..5].copy_from_slice(&[0x80, 0x80, 0x80, 0x80]);
    r[5] = 0x20 | 0x02; // Cruz (0x20) + direcional 2 (leste)
    r[6] = 0x02; // R1 (bit 1)
    r[8] = 0x80; // L2 analógico em ~50%
    r[10] = 0x34;
    r[11] = 0x12;
    let mut s = ControllerState::default();
    ps4::Ps4Decoder::default().decode(&r, &mut s).unwrap();
    assert_eq!(s.buttons.0, Buttons::SOUTH | Buttons::R1);
    assert_eq!(s.hat, Hat::E);
    assert_eq!((s.lx, s.ly, s.rx, s.ry), (0, 0, 0, 0));
    assert_eq!(s.lt, 0x80 * 257);
    assert_eq!(s.device_time, 0x1234);
}

/// Valores nos extremos: direcional "nada" (8) e analógicos totalmente para um canto.
#[test]
fn ps4_neutral_hat_and_extremes() {
    let mut r = [0u8; 64];
    r[0] = 1;
    r[1] = 0;
    r[2] = 255;
    r[5] = 8;
    let mut s = ControllerState::default();
    ps4::Ps4Decoder::default().decode(&r, &mut s).unwrap();
    assert_eq!(s.hat, Hat::Neutral);
    assert_eq!(s.lx, -32768);
    assert_eq!(s.ly, 127 * 256);
}

/// O relatório Bluetooth só é aceito com CRC válido; adulterar um byte tem que ser detectado,
/// e desligar a verificação (`verify_crc = false`) deixa passar.
#[test]
fn ps4_bluetooth_crc() {
    let mut st = ControllerState::default();
    st.buttons.0 = Buttons::NORTH | Buttons::L3;
    st.lx = 12345;
    let mut r = [0u8; 78];
    ps4::encode_bt(&st, 5, &mut r);
    let mut out = ControllerState::default();
    let mut d = ps4::Ps4Decoder::default();
    d.decode(&r, &mut out).unwrap();
    assert!(out.buttons.contains(Buttons::NORTH | Buttons::L3));
    r[20] ^= 1; // corrompe 1 bit no meio do relatório
    assert_eq!(d.decode(&r, &mut out), Err(DecodeError::BadChecksum));
    d.verify_crc = false;
    assert!(d.decode(&r, &mut out).is_ok());
}

/// Relatório Xbox montado à mão (veja o layout em `src/xbox.rs`).
#[test]
fn xbox_known_report() {
    let mut r = [0u8; 17];
    r[0] = 1;
    r[1..3].copy_from_slice(&0x8000u16.to_le_bytes());
    r[3..5].copy_from_slice(&0x0000u16.to_le_bytes()); // LY todo para cima
    r[5..7].copy_from_slice(&0xFFFFu16.to_le_bytes());
    r[9..11].copy_from_slice(&1023u16.to_le_bytes()); // LT apertado até o fim (10 bits)
    r[13] = 3; // direcional: leste
    r[14..16].copy_from_slice(&(1u16 | 1 << 4 | 1 << 11).to_le_bytes()); // A (bit 0), Y (bit 4), Menu (bit 11)
    r[16] = 1; // botão Share
    let mut s = ControllerState::default();
    xbox::XboxBtDecoder.decode(&r, &mut s).unwrap();
    assert_eq!(s.buttons.0, Buttons::SOUTH | Buttons::NORTH | Buttons::START | Buttons::SHARE);
    assert_eq!(s.hat, Hat::E);
    assert_eq!((s.lx, s.ly, s.rx), (0, -32768, 32767));
    assert_eq!(s.lt, 65535);
    assert_eq!(s.rt, 0);
}

/// Teste de robustez: alimenta os decodificadores com relatórios de **todos** os tamanhos
/// de 0 a 100 bytes e todos os primeiros bytes possíveis, com conteúdo embaralhado. O que
/// importa é não haver pânico; se algum índice estivesse fora dos limites, o teste cairia.
#[test]
fn malformed_input_never_panics() {
    // Todos os comprimentos 0..=100 para cada primeiro byte, mais lixo com padrão.
    for kind in [Kind::Ps4, Kind::Ps5, Kind::XboxBluetooth] {
        let mut d = AnyDecoder::new(kind);
        for first in 0..=255u8 {
            for len in 0..=100usize {
                let mut buf = vec![first; len];
                for (i, b) in buf.iter_mut().enumerate().skip(1) {
                    *b = (i as u8).wrapping_mul(first).wrapping_add(0x5A);
                }
                let mut s = ControllerState::default();
                let _ = d.decode(&buf, &mut s);
            }
        }
    }
}

/// Contrato do `ReportDecoder`: se a decodificação falha, o estado fica **intocado**.
#[test]
fn error_leaves_state_untouched() {
    let mut s = ControllerState { lx: 7, ..Default::default() };
    let before = s;
    assert!(ps4::Ps4Decoder::default().decode(&[0x01, 1, 2], &mut s).is_err());
    assert!(xbox::XboxBtDecoder.decode(&[0x02; 20], &mut s).is_err());
    assert_eq!(s, before);
}

/// A comparação de estados gera os eventos certos, na ordem certa, e respeita a zona morta
/// (o gatilho que mudou só 3 pontos, com zona morta 8, não gera evento).
#[test]
fn diff_events() {
    let a = ControllerState::default();
    let mut b = a;
    b.buttons.0 = Buttons::SOUTH | Buttons::START;
    b.hat = Hat::N;
    b.lx = 1000;
    b.rt = 3; // dentro da zona morta: deve ser ignorado
    let mut q = EventQueue::new();
    diff(&a, &b, 8, &mut q);
    let mut ev = vec![];
    while let Some(e) = q.pop() {
        ev.push(e);
    }
    assert_eq!(
        ev,
        vec![
            Event::ButtonDown(Buttons::SOUTH),
            Event::ButtonDown(Buttons::START),
            Event::Hat(Hat::N),
            Event::Axis(0, 1000),
        ]
    );
}

/// A fila tem 32 posições: ao receber 40 eventos, guarda 32 e conta 8 descartados.
#[test]
fn queue_overflow_counts_drops() {
    let mut q = EventQueue::new();
    for _ in 0..40 {
        q.push(Event::ButtonDown(1));
    }
    assert_eq!(q.len(), 32);
    assert_eq!(q.dropped, 8);
}
