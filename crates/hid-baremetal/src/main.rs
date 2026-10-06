//! Firmware **bare-metal** que roda o `hid-core` dentro do QEMU (máquina `virt`, RISC-V 32 bits).
//!
//! # O que é "bare-metal" e por que simulamos?
//!
//! *Bare-metal* significa rodar direto no hardware, **sem sistema operacional**: nada de
//! arquivos, threads ou `println!`. O programa é o dono do processador e precisa fazer tudo
//! sozinho (inicializar a pilha de memória, escrever na porta serial, desligar a máquina).
//! É assim que funciona o firmware de um microcontrolador.
//!
//! Para não depender de uma placa física, usamos o **QEMU**, um emulador que simula um
//! computador RISC-V completo. O código é o mesmo `hid-core` que roda no Linux.
//!
//! # O que este programa faz
//!
//! 1. Embute (`include_bytes!`) as gravações de teste geradas por `hidctl fixtures`.
//! 2. Decodifica cada relatório lendo, antes e depois, os contadores do processador
//!    (`cycle` e `instret`, ou seja, ciclos e **instruções retiradas**).
//! 3. Imprime na porta serial linhas `BENCH ...`, que o `hidctl sim-report` transforma em
//!    latência e uso de CPU. Rode tudo com `scripts/sim.sh`.
//!
//! O QEMU é iniciado com `-icount shift=0`, que faz o tempo virtual avançar **uma unidade
//! por instrução executada**. Assim as medidas são determinísticas: rodar duas vezes dá o
//! mesmo número, ao contrário de medir tempo real, que varia a cada execução.
//!
//! # Etapas medidas (por relatório)
//!
//! * `overhead`: duas leituras seguidas do contador, sem nada no meio (o custo de medir).
//! * `walk`: só percorrer o arquivo de teste e entregar o relatório (o custo do "ambiente").
//! * `decode`: só `ReportDecoder::decode`.
//! * `pipeline`: decodificar + comparar com o estado anterior (`diff`) + esvaziar a fila de
//!   eventos, ou seja, uma iteração completa de um driver.

// Sem a biblioteca padrão (`no_std`) e sem a função `main` convencional (`no_main`): não há
// sistema operacional para chamá-la, então definimos o ponto de entrada nós mesmos.
#![no_std]
#![no_main]

use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::hint::black_box;
use core::panic::PanicInfo;
use core::sync::atomic::{Ordering, compiler_fence};

use hid_core::state::FNV_OFFSET;
use hid_core::{AnyDecoder, ControllerState, EventQueue, Kind, ReportDecoder, diff};

// Código de partida em assembly RISC-V. É a primeira coisa executada quando a máquina liga:
//   1. aponta o registrador de pilha `sp` para o topo da área de pilha (definida em link.ld);
//   2. zera a região `.bss` (variáveis globais sem valor inicial), pois a RAM começa com lixo;
//   3. chama a função `main` em Rust;
//   4. se `main` retornar, fica parado (`wfi` = esperar interrupção).
global_asm!(
    r#"
    .section .text.init
    .global _start
_start:
    la      sp, _stack_top
    la      t0, _sbss
    la      t1, _ebss
1:  bgeu    t0, t1, 2f
    sw      zero, 0(t0)
    addi    t0, t0, 4
    j       1b
2:  call    main
3:  wfi
    j       3b
"#
);

// ---- Dispositivos da máquina QEMU "virt" ----------------------------------------------
//
// Em bare-metal, falamos com o hardware lendo e escrevendo em **endereços de memória**
// especiais ("MMIO"). Estes endereços são os da máquina `virt` do QEMU.

/// Porta serial (UART tipo ns16550). Escrever um byte nesse endereço o envia ao terminal.
const UART0: *mut u8 = 0x1000_0000 as *mut u8;
/// Dispositivo "de teste" do QEMU: escrever um código aqui encerra a simulação.
const SIFIVE_TEST: *mut u32 = 0x10_0000 as *mut u32;

/// Permite usar `write!`/`writeln!` (formatação de texto) escrevendo na porta serial.
struct Uart;

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for b in s.bytes() {
            // SAFETY: UART0 é o endereço fixo da porta serial da máquina `virt`. A escrita é
            // `volatile` para o compilador não a otimizar, pois tem efeito no hardware.
            unsafe { UART0.write_volatile(b) };
        }
        Ok(())
    }
}

/// Encerra o QEMU. Código 0 = sucesso; outro valor = falha com esse código.
fn exit(code: u32) -> ! {
    // Protocolo do dispositivo: 0x5555 = sucesso; (código << 16) | 0x3333 = falha com `código`.
    let v = if code == 0 { 0x5555 } else { (code << 16) | 0x3333 };
    // SAFETY: endereço fixo do dispositivo de teste do QEMU (mesma lógica da UART).
    unsafe { SIFIVE_TEST.write_volatile(v) };
    loop {
        unsafe { asm!("wfi") };
    }
}

/// Chamado se o programa entrar em pânico (bug). Sem SO, precisamos dizer o que fazer:
/// imprimimos a mensagem na serial e encerramos com erro.
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let _ = writeln!(Uart, "PANIC: {info}");
    exit(2)
}

// ---- Contadores de desempenho -----------------------------------------------------------
//
// RISC-V tem registradores especiais, os CSRs (*Control and Status Registers*), que o
// programa lê com a instrução `csrr`. `cycle` conta ciclos e `instret` conta instruções
// concluídas. Lendo-os antes e depois de um trecho, a diferença é o custo desse trecho.

/// Lê o contador de ciclos do processador (CSR `cycle`). No QEMU é derivado do relógio virtual.
#[inline(always)]
fn cycles() -> u32 {
    let x: u32;
    // SAFETY: ler um CSR de contador não acessa memória nem altera o estado da máquina.
    unsafe { asm!("csrr {}, cycle", out(reg) x, options(nostack)) };
    x
}

/// Lê o contador de instruções retiradas (CSR `instret`). É a medida **exata e determinística**
/// que usamos como métrica principal.
#[inline(always)]
fn instret() -> u32 {
    let x: u32;
    // SAFETY: idem: apenas lê um contador.
    unsafe { asm!("csrr {}, instret", out(reg) x, options(nostack)) };
    x
}

/// Acumulador de medições de uma etapa: quantas, total, mínimo e máximo.
#[derive(Clone, Copy)]
struct Measure {
    n: u32,
    cyc_total: u64,
    cyc_min: u32,
    cyc_max: u32,
    ins_total: u64,
    ins_max: u32,
}

impl Measure {
    const fn new() -> Self {
        Measure { n: 0, cyc_total: 0, cyc_min: u32::MAX, cyc_max: 0, ins_total: 0, ins_max: 0 }
    }
    /// Registra uma medição: `c0/c1` são os ciclos antes/depois e `i0/i1` as instruções
    /// antes/depois. `wrapping_sub` trata corretamente o contador de 32 bits que dá a volta.
    #[inline(always)]
    fn add(&mut self, c0: u32, c1: u32, i0: u32, i1: u32) {
        let c = c1.wrapping_sub(c0);
        self.n += 1;
        self.cyc_total += c as u64;
        self.cyc_min = self.cyc_min.min(c);
        self.cyc_max = self.cyc_max.max(c);
        let i = i1.wrapping_sub(i0);
        self.ins_total += i as u64;
        self.ins_max = self.ins_max.max(i);
    }
}

/// Mede o trecho `$body` uma vez e soma o resultado em `$m`, devolvendo o valor de `$body`.
/// Os `compiler_fence` impedem o compilador de mover código para dentro ou para fora do
/// trecho medido, o que falsearia a medida.
macro_rules! timed {
    ($m:expr, $body:expr) => {{
        compiler_fence(Ordering::SeqCst);
        let (i0, c0) = (instret(), cycles());
        compiler_fence(Ordering::SeqCst);
        let r = $body;
        compiler_fence(Ordering::SeqCst);
        let (c1, i1) = (cycles(), instret());
        compiler_fence(Ordering::SeqCst);
        $m.add(c0, c1, i0, i1);
        r
    }};
}

// ---- Arquivos de teste embutidos ---------------------------------------------------------
//
// Sem sistema de arquivos, os dados de teste vão **dentro do executável**. Cada arquivo é
// o `.bin` gerado por `hidctl fixtures`: uma sequência de `[u16 tamanho][bytes do relatório]`.

/// Uma gravação de teste embutida no binário: nome, tipo de controle e os bytes.
struct Fixture {
    name: &'static str,
    kind: Kind,
    blob: &'static [u8],
}

/// Embute `fixtures/<nome>.bin` no executável em tempo de compilação.
macro_rules! fixture {
    ($name:literal, $kind:expr) => {
        Fixture { name: $name, kind: $kind, blob: include_bytes!(concat!("../../../fixtures/", $name, ".bin")) }
    };
}

static FIXTURES: &[Fixture] = &[
    fixture!("ps4-idle", Kind::Ps4),
    fixture!("ps4-sweep", Kind::Ps4),
    fixture!("ps4-mash", Kind::Ps4),
    fixture!("ps4-triggers", Kind::Ps4),
    fixture!("ps4-mixed", Kind::Ps4),
    fixture!("ps4bt-mixed", Kind::Ps4),
    fixture!("xbox-idle", Kind::XboxBluetooth),
    fixture!("xbox-sweep", Kind::XboxBluetooth),
    fixture!("xbox-mash", Kind::XboxBluetooth),
    fixture!("xbox-triggers", Kind::XboxBluetooth),
    fixture!("xbox-mixed", Kind::XboxBluetooth),
];

/// Percorre os registros `[u16 tamanho][bytes]` do blob, devolvendo um relatório por vez.
struct Reports<'a>(&'a [u8]);

impl<'a> Iterator for Reports<'a> {
    type Item = &'a [u8];
    #[inline(always)]
    fn next(&mut self) -> Option<&'a [u8]> {
        if self.0.len() < 2 {
            return None;
        }
        let len = u16::from_le_bytes([self.0[0], self.0[1]]) as usize;
        let (rec, rest) = self.0[2..].split_at_checked(len)?;
        self.0 = rest;
        Some(rec)
    }
}

/// Imprime uma linha `BENCH` na serial com as medidas de uma etapa (formato lido pelo
/// `hidctl sim-report`).
fn emit(out: &mut Uart, fixture: &str, stage: &str, m: &Measure, extra: core::fmt::Arguments) {
    let _ = writeln!(
        out,
        "BENCH fixture={fixture} stage={stage} n={} cyc_total={} cyc_min={} cyc_max={} ins_total={} ins_max={} {extra}",
        m.n, m.cyc_total, m.cyc_min, m.cyc_max, m.ins_total, m.ins_max
    );
}

/// Função principal. `no_mangle` mantém o nome `main` para o código de partida a encontrar.
#[unsafe(no_mangle)]
pub extern "C" fn main() -> ! {
    let mut out = Uart;
    let _ = writeln!(out, "HIDSIM start arch=riscv32imac fixtures={}", FIXTURES.len());

    // Aquecimento: roda o caminho uma vez para a primeira gravação não ser tratada diferente.
    {
        let mut d = AnyDecoder::new(Kind::Ps4);
        let mut s = ControllerState::default();
        let _ = d.decode(black_box(&[0u8; 64]), &mut s);
    }

    for f in FIXTURES {
        // overhead: nada entre as duas leituras (mede o custo de medir)
        let mut m_over = Measure::new();
        for _ in Reports(f.blob) {
            timed!(m_over, black_box(()));
        }
        emit(&mut out, f.name, "overhead", &m_over, format_args!(""));

        // walk: percorre os registros e entrega cada um ao `black_box`.
        // (`black_box` impede o compilador de descartar o trabalho por "não ser usado".)
        let mut m_walk = Measure::new();
        let mut it = Reports(f.blob);
        loop {
            let r = timed!(m_walk, it.next());
            match r {
                Some(r) => {
                    black_box(r);
                }
                None => break,
            }
        }
        m_walk.n -= 1; // a última chamada devolveu `None` (fim dos dados) e não é um relatório
        emit(&mut out, f.name, "walk", &m_walk, format_args!(""));

        // decode: apenas a decodificação. Também calculamos o hash dos estados para o
        // `hidctl` comparar com o resultado do Linux.
        let mut m_dec = Measure::new();
        let mut dec = AnyDecoder::new(f.kind);
        let mut s = ControllerState::default();
        let (mut ok, mut err) = (0u32, 0u32);
        let mut hash = FNV_OFFSET;
        for r in Reports(f.blob) {
            let mut next = s;
            let res = timed!(m_dec, dec.decode(black_box(r), &mut next));
            if res.is_ok() {
                ok += 1;
                hash = next.fold_hash(hash);
                s = next;
            } else {
                err += 1;
            }
        }
        emit(&mut out, f.name, "decode", &m_dec, format_args!("ok={ok} err={err} hash={hash:016x}"));

        // pipeline completo: decodificar + comparar com o estado anterior + esvaziar a fila
        let mut m_pipe = Measure::new();
        let mut dec = AnyDecoder::new(f.kind);
        let mut cur = ControllerState::default();
        let mut q = EventQueue::new();
        let mut events = 0u32;
        for r in Reports(f.blob) {
            let mut next = cur;
            let n = timed!(m_pipe, {
                if dec.decode(black_box(r), &mut next).is_ok() {
                    diff(&cur, &next, 0, &mut q);
                }
                let mut n = 0u32;
                while let Some(e) = q.pop() {
                    black_box(e);
                    n += 1;
                }
                n
            });
            events += n;
            cur = next;
        }
        emit(&mut out, f.name, "pipeline", &m_pipe, format_args!("events={events}"));
    }

    let _ = writeln!(out, "HIDSIM done");
    exit(0)
}
