//! Formato de gravação `.hidrec`: guardar uma sessão de controle em arquivo e reproduzi-la
//! depois, idêntica, quantas vezes for preciso.
//!
//! Gravar uma sessão real (`hidctl record`) e usá-la como teste é a melhor forma de
//! capturar bugs: se o decodificador errar com o seu controle, a gravação reproduz o erro
//! em qualquer máquina, sem o controle.
//!
//! # Formato (inteiros em little-endian)
//!
//! ```text
//! cabeçalho (12 bytes):
//!     "HIDREC01"   8 bytes: identifica o arquivo e a versão do formato
//!     tipo         1 byte: 0 = xbox-bt, 1 = ps4
//!     reservado    3 bytes: zeros
//! depois, repetido até o fim do arquivo (um registro por relatório):
//!     t_ns         8 bytes (u64): instante de chegada, em nanossegundos
//!     len          2 bytes (u16): tamanho do relatório
//!     dados        len bytes: o relatório HID cru
//! ```

use crate::{Payload, Sample, Source};
use hid_core::Kind;
use std::io::{self, Read, Write};

/// Assinatura que abre todo arquivo `.hidrec`.
const MAGIC: &[u8; 8] = b"HIDREC01";

fn kind_to_u8(k: Kind) -> u8 {
    match k {
        Kind::XboxBluetooth => 0,
        Kind::Ps4 => 1,
        Kind::Ps5 => 2,
    }
}

fn kind_from_u8(v: u8) -> io::Result<Kind> {
    match v {
        0 => Ok(Kind::XboxBluetooth),
        1 => Ok(Kind::Ps4),
        2 => Ok(Kind::Ps5),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "unknown kind in recording")),
    }
}

/// Escreve gravações. Funciona sobre qualquer destino que implemente `Write`
/// (arquivo, memória...).
pub struct Writer<W: Write> {
    w: W,
}

impl<W: Write> Writer<W> {
    /// Cria o gravador e escreve o cabeçalho.
    pub fn new(mut w: W, kind: Kind) -> io::Result<Self> {
        w.write_all(MAGIC)?;
        w.write_all(&[kind_to_u8(kind), 0, 0, 0])?;
        Ok(Writer { w })
    }

    /// Acrescenta um relatório com o instante `t_ns` em que chegou.
    pub fn write_report(&mut self, t_ns: u64, report: &[u8]) -> io::Result<()> {
        let len = u16::try_from(report.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "report too long"))?;
        self.w.write_all(&t_ns.to_le_bytes())?;
        self.w.write_all(&len.to_le_bytes())?;
        self.w.write_all(report)
    }

    /// Descarrega os dados pendentes e devolve o destino.
    pub fn finish(mut self) -> io::Result<W> {
        self.w.flush()?;
        Ok(self.w)
    }
}

/// Lê gravações. É uma [`Source`], então pode ser usado como qualquer outra fonte.
pub struct Reader<R: Read> {
    r: R,
    /// Tipo de controle registrado no cabeçalho do arquivo.
    pub kind: Kind,
}

impl<R: Read> Reader<R> {
    /// Abre a gravação, conferindo a assinatura e o tipo no cabeçalho.
    pub fn new(mut r: R) -> io::Result<Self> {
        let mut head = [0u8; 12];
        r.read_exact(&mut head)?;
        if &head[..8] != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a HIDREC01 file"));
        }
        Ok(Reader { r, kind: kind_from_u8(head[8])? })
    }
}

impl<R: Read> Source for Reader<R> {
    fn next(&mut self) -> io::Result<Option<Sample>> {
        let mut h = [0u8; 10];
        // Se não há mais nem o cabeçalho de um registro, o arquivo acabou normalmente.
        match self.r.read_exact(&mut h) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
        let t_ns = u64::from_le_bytes(h[..8].try_into().unwrap());
        let len = u16::from_le_bytes([h[8], h[9]]) as usize;
        let mut data = vec![0u8; len];
        self.r.read_exact(&mut data)?;
        Ok(Some(Sample { t_ns, payload: Payload::Report(data) }))
    }
}

/// Grava uma lista inteira de amostras de uma vez. Amostras que não são relatórios crus
/// (estados já decodificados) são ignoradas, pois o formato só guarda bytes de relatórios.
pub fn write_all<W: Write>(w: W, kind: Kind, samples: &[Sample]) -> io::Result<W> {
    let mut wr = Writer::new(w, kind)?;
    for s in samples {
        if let Payload::Report(r) = &s.payload {
            wr.write_report(s.t_ns, r)?;
        }
    }
    wr.finish()
}

/// Converte amostras no "blob" compacto embutido no firmware bare-metal:
/// `repetido { u16 tamanho, bytes }`. O firmware não precisa dos instantes de tempo,
/// então eles são omitidos para economizar memória.
pub fn to_firmware_blob(samples: &[Sample]) -> Vec<u8> {
    let mut out = Vec::new();
    for s in samples {
        if let Payload::Report(r) = &s.payload {
            out.extend_from_slice(&(r.len() as u16).to_le_bytes());
            out.extend_from_slice(r);
        }
    }
    out
}
