use hid_core::state::ControllerState;
use hid_core::{AnyDecoder, Kind};
use hid_testkit::harness::run;
use hid_testkit::record::{self, Reader};
use hid_testkit::scenario::{self, Scenario, quantise, states};
use hid_testkit::{Payload, VecSource};

// Testes do ambiente de testes: garantem que a infraestrutura em si é confiável.

/// Ida e volta: estado -> bytes do controle -> decodificador -> estado. Para cada cenário e
/// cada controle, o resultado tem que ser **idêntico** ao original (após a perda de precisão
/// natural do formato, aplicada por `quantise`). Um erro aqui indicaria que o codificador e
/// o decodificador discordam sobre o formato.
#[test]
fn roundtrip_every_scenario_both_devices() {
    for kind in [Kind::Ps4, Kind::Ps5, Kind::XboxBluetooth] {
        for sc in Scenario::ALL {
            let samples = scenario::reports(kind, sc, 2000, 250, 42);
            let want: Vec<ControllerState> = states(sc, 2000, 42).iter().map(|s| quantise(kind, s)).collect();
            let mut dec = AnyDecoder::new(kind);
            let mut got = vec![];
            let mut src = VecSource::new(samples);
            let st = run(&mut src, &mut dec, 0, |_, s, _| got.push(*s)).unwrap();
            assert_eq!(st.errors, 0, "{kind:?} {sc:?}");
            assert_eq!(got.len(), want.len());
            for (i, (g, w)) in got.iter().zip(&want).enumerate() {
                // O carimbo de tempo só existe no PS4 (e vai truncado em 16 bits no relatório).
                let mut w = *w;
                if kind == Kind::XboxBluetooth { w.device_time = 0; } 
                assert_eq!(g, &w, "{kind:?} {sc:?} sample {i}");
            }
        }
    }
}

/// A perda de precisão dos formatos é pequena e limitada (no máximo 1 passo do controle).
#[test]
fn quantisation_error_is_small() {
    // Os formatos têm perda, mas nunca maior que 1 passo da resolução do controle.
    for s in states(Scenario::Mixed, 3000, 7) {
        let q = quantise(Kind::Ps4, &s);
        assert!((q.lx as i32 - s.lx as i32).abs() <= 257);
        let q = quantise(Kind::XboxBluetooth, &s);
        assert_eq!(q.lx, s.lx);
        assert!((q.lt as i32 - s.lt as i32).abs() <= 64);
    }
}

/// Gravar em `.hidrec` e ler de volta devolve exatamente as mesmas amostras.
#[test]
fn recording_roundtrip() {
    let samples = scenario::reports(Kind::Ps4, Scenario::Mixed, 300, 250, 1);
    let bytes = record::write_all(Vec::new(), Kind::Ps4, &samples).unwrap();
    let mut rd = Reader::new(&bytes[..]).unwrap();
    assert_eq!(rd.kind, Kind::Ps4);
    let mut back = vec![];
    while let Some(s) = hid_testkit::Source::next(&mut rd).unwrap() {
        back.push(s);
    }
    assert_eq!(back, samples);
}

/// Relatórios ruins são **contados**, não fatais: um com ID inválido e um truncado entre 100
/// relatórios resultam em 98 decodificados e um erro de cada tipo.
#[test]
fn corrupt_reports_are_counted_not_fatal() {
    let mut samples = scenario::reports(Kind::Ps4, Scenario::Mash, 100, 250, 3);
    if let Payload::Report(r) = &mut samples[10].payload { r[0] = 0x77; }
    if let Payload::Report(r) = &mut samples[20].payload { r.truncate(5); }
    let mut dec = AnyDecoder::new(Kind::Ps4);
    let st = run(&mut VecSource::new(samples), &mut dec, 0, |_, _, _| {}).unwrap();
    assert_eq!((st.decoded, st.unknown_id, st.too_short), (98, 1, 1));
}

/// Mesma semente, mesmos bytes: sem isso, as comparações Linux x bare-metal não fariam sentido.
#[test]
fn deterministic_scenarios() {
    assert_eq!(scenario::reports(Kind::Ps4, Scenario::Mixed, 100, 250, 9),
               scenario::reports(Kind::Ps4, Scenario::Mixed, 100, 250, 9));
}
