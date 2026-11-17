//! Driver bare-metal x86-64 do DualSense (PI IV).
//!
//! Boot Multiboot -> long mode -> xHCI por PCI -> enumeração USB -> MSI no LAPIC.
//! A cada interrupção do xHCI: T1 = RDTSCP na entrada do tratador; o relatório é decodificado
//! pelo mesmo `hid-core` do Linux; T2 = RDTSCP ao fim da decodificação. L = T2 - T1.
//! Parâmetros pela linha de comando do QEMU (-append): secs=50 aquec=5 csv=0.

#![no_std]
#![no_main]

mod xhci;

use core::arch::{asm, global_asm, x86_64::__cpuid};
use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use hid_core::ps5::{self, Ps5Decoder};
use hid_core::{ControllerState, ReportDecoder};

global_asm!(include_str!("boot.s"));

// ---------- portas de E/S ----------

unsafe fn outb(port: u16, v: u8) {
    asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags));
}
unsafe fn inb(port: u16) -> u8 {
    let v;
    asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags));
    v
}
unsafe fn outl(port: u16, v: u32) {
    asm!("out dx, eax", in("dx") port, in("eax") v, options(nomem, nostack, preserves_flags));
}
unsafe fn inl(port: u16) -> u32 {
    let v;
    asm!("in eax, dx", out("eax") v, in("dx") port, options(nomem, nostack, preserves_flags));
    v
}

// ---------- serial COM1 ----------

const COM1: u16 = 0x3F8;

pub struct Serial;

impl Serial {
    fn iniciar() {
        unsafe {
            outb(COM1 + 1, 0x00);
            outb(COM1 + 3, 0x80);
            outb(COM1, 0x01); // 115200 baud
            outb(COM1 + 1, 0x00);
            outb(COM1 + 3, 0x03);
            outb(COM1 + 2, 0xC7);
            outb(COM1 + 4, 0x0B);
        }
    }
    fn put(b: u8) {
        unsafe {
            while inb(COM1 + 5) & 0x20 == 0 {}
            outb(COM1, b);
        }
    }
}

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                Serial::put(b'\r');
            }
            Serial::put(b);
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! println {
    ($($t:tt)*) => {{ let _ = core::fmt::Write::write_fmt(&mut $crate::Serial, format_args!("{}\n", format_args!($($t)*))); }};
}

/// Encerra o QEMU (isa-debug-exit em 0xF4): código de saída 1 = sucesso, 3 = falha.
pub fn sair(falha: bool) -> ! {
    unsafe { outb(0xF4, falha as u8) };
    loop {
        unsafe { asm!("cli; hlt") };
    }
}

// ---------- TSC ----------

/// RDTSCP seguido de LFENCE: espera as instruções anteriores e impede que as seguintes
/// comecem antes da leitura.
#[inline(always)]
pub fn tsc() -> u64 {
    let (lo, hi): (u32, u32);
    unsafe {
        asm!("rdtscp", "lfence", out("eax") lo, out("edx") hi, out("ecx") _,
             options(nomem, nostack, preserves_flags));
    }
    ((hi as u64) << 32) | lo as u64
}

/// Frequência do TSC em kHz: folha 0x40000010 do hipervisor (QEMU/KVM com invtsc) ou PIT.
#[allow(unused_unsafe)]
fn tsc_khz() -> (u64, &'static str) {
    let h = unsafe { __cpuid(0x4000_0000) };
    if h.eax >= 0x4000_0010 {
        let k = unsafe { __cpuid(0x4000_0010) }.eax;
        if k != 0 {
            return (k as u64, "CPUID 0x40000010");
        }
    }
    // PIT canal 2, modo 0, 10 ms
    unsafe {
        outb(0x61, inb(0x61) & !0x03);
        outb(0x43, 0b1011_0000);
        let n: u16 = 11932;
        outb(0x42, n as u8);
        outb(0x42, (n >> 8) as u8);
        outb(0x61, (inb(0x61) & !0x02) | 0x01);
        let t0 = tsc();
        while inb(0x61) & 0x20 == 0 {}
        ((tsc() - t0) / 10, "PIT (10 ms)")
    }
}

#[allow(unused_unsafe)]
fn checar_cpu() {
    if unsafe { __cpuid(0x8000_0001) }.edx & (1 << 27) == 0 {
        println!("ERRO: CPU sem RDTSCP (use -cpu host)");
        sair(true);
    }
    let inv = unsafe { __cpuid(0x8000_0007) }.edx & (1 << 8) != 0;
    if !inv {
        println!("AVISO: TSC não invariante (use -cpu host,migratable=no,+invtsc)");
    }
}

// ---------- PCI ----------

fn pci_end(b: u8, d: u8, f: u8, off: u8) -> u32 {
    0x8000_0000 | (b as u32) << 16 | (d as u32) << 11 | (f as u32) << 8 | (off & 0xFC) as u32
}
fn pci_ler(b: u8, d: u8, f: u8, off: u8) -> u32 {
    unsafe {
        outl(0xCF8, pci_end(b, d, f, off));
        inl(0xCFC)
    }
}
fn pci_escrever(b: u8, d: u8, f: u8, off: u8, v: u32) {
    unsafe {
        outl(0xCF8, pci_end(b, d, f, off));
        outl(0xCFC, v);
    }
}

fn achar_xhci() -> Option<(u8, u8, u8)> {
    for b in 0..=255u8 {
        for d in 0..32u8 {
            for f in 0..8u8 {
                if pci_ler(b, d, f, 0) & 0xFFFF == 0xFFFF {
                    if f == 0 {
                        break;
                    }
                    continue;
                }
                if pci_ler(b, d, f, 8) >> 8 == 0x0C_03_30 {
                    return Some((b, d, f));
                }
            }
        }
    }
    None
}

/// Programa MSI-X (preferido; é o que o qemu-xhci expõe) ou MSI para entregar `vetor`
/// ao LAPIC `apic`. Só a entrada 0 (interruptor 0) é usada.
fn ligar_msi(b: u8, d: u8, f: u8, vetor: u8, apic: u32) {
    if (pci_ler(b, d, f, 0x04) >> 16) & 0x10 == 0 {
        println!("ERRO: xHCI sem lista de capabilities PCI");
        sair(true);
    }
    let (mut msi, mut msix) = (0u8, 0u8);
    let mut p = (pci_ler(b, d, f, 0x34) & 0xFC) as u8;
    while p != 0 {
        let h = pci_ler(b, d, f, p);
        match h & 0xFF {
            0x05 => msi = p,
            0x11 => msix = p,
            _ => {}
        }
        p = ((h >> 8) & 0xFC) as u8;
    }
    let endereco = 0xFEE0_0000 | apic << 12;
    let cmd = pci_ler(b, d, f, 0x04);
    pci_escrever(b, d, f, 0x04, (cmd & 0xFFFF) | 1 << 10); // desliga INTx

    if msix != 0 {
        let h = pci_ler(b, d, f, msix);
        let tab = pci_ler(b, d, f, msix + 4);
        let bir = (tab & 7) as u8;
        let bar = pci_ler(b, d, f, 0x10 + 4 * bir);
        let mut base = (bar & !0xF) as u64;
        if bar & 0b110 == 0b100 {
            base |= (pci_ler(b, d, f, 0x14 + 4 * bir) as u64) << 32;
        }
        let e = base + (tab & !7) as u64; // entrada 0
        unsafe {
            write_volatile(e as *mut u32, endereco);
            write_volatile((e + 4) as *mut u32, 0);
            write_volatile((e + 8) as *mut u32, vetor as u32);
            write_volatile((e + 12) as *mut u32, 0); // desmascara
        }
        // Enable (bit 15), sem Function Mask (bit 14).
        pci_escrever(b, d, f, msix, (h & !(1 << 30)) | 1 << 31);
        println!("interrupção: MSI-X, vetor {vetor:#x}, LAPIC {apic}");
    } else if msi != 0 {
        let h = pci_ler(b, d, f, msi);
        pci_escrever(b, d, f, msi + 4, endereco);
        if (h >> 16) & 0x80 != 0 {
            pci_escrever(b, d, f, msi + 8, 0);
            pci_escrever(b, d, f, msi + 12, vetor as u32);
        } else {
            pci_escrever(b, d, f, msi + 8, vetor as u32);
        }
        pci_escrever(b, d, f, msi, (h & !(0x70 << 16)) | 1 << 16);
        println!("interrupção: MSI, vetor {vetor:#x}, LAPIC {apic}");
    } else {
        println!("ERRO: xHCI sem MSI nem MSI-X");
        sair(true);
    }
}

// ---------- IDT, PIC, LAPIC ----------

const VETOR_XHCI: u8 = 0x40;
const LAPIC: u64 = 0xFEE0_0000;

#[repr(C, align(16))]
struct Idt([u64; 512]);
static mut IDT: Idt = Idt([0; 512]);

extern "C" {
    fn isr_xhci_stub();
    fn isr_padrao_stub();
    fn isr_espuria_stub();
}

fn idt_set(v: usize, h: u64) {
    let idt = unsafe { &mut *addr_of_mut!(IDT) };
    idt.0[2 * v] = (h & 0xFFFF) | 0x08 << 16 | 0x8E00 << 32 | ((h >> 16) & 0xFFFF) << 48;
    idt.0[2 * v + 1] = h >> 32;
}

fn iniciar_interrupcoes() -> u32 {
    for v in 0..256 {
        idt_set(v, isr_padrao_stub as *const () as u64);
    }
    idt_set(VETOR_XHCI as usize, isr_xhci_stub as *const () as u64);
    idt_set(0xFF, isr_espuria_stub as *const () as u64);
    #[repr(C, packed)]
    struct Ptr {
        lim: u16,
        base: u64,
    }
    let ptr = Ptr { lim: 4095, base: addr_of!(IDT) as u64 };
    unsafe {
        asm!("lidt [{}]", in(reg) &ptr, options(readonly, nostack, preserves_flags));
        outb(0x21, 0xFF); // mascara o PIC 8259
        outb(0xA1, 0xFF);
        write_volatile((LAPIC + 0xF0) as *mut u32, 0x1FF); // SVR: habilita, espúria 0xFF
        write_volatile((LAPIC + 0x80) as *mut u32, 0); // TPR
        read_volatile((LAPIC + 0x20) as *const u32) >> 24 // ID do LAPIC
    }
}

#[no_mangle]
extern "C" fn isr_padrao(pilha: *const u64) -> ! {
    let p = unsafe { core::slice::from_raw_parts(pilha, 4) };
    println!("ERRO: exceção ou interrupção inesperada, pilha {:#x} {:#x} {:#x} {:#x}", p[0], p[1], p[2], p[3]);
    sair(true)
}

// ---------- medição ----------

const MAX: usize = 65536;
static mut LAT: [u32; MAX] = [0; MAX]; // T2 - T1, ciclos
static mut PARSE: [u32; MAX] = [0; MAX]; // T2 - início do parse, ciclos
static mut SEQ: [u8; MAX] = [0; MAX];

struct Medicao {
    aquec_fim: u64,
    fim: u64,
    n: usize,
    total_irq: u64,
    isr_ciclos: u64,
    perdidos: u32,
    duplicados: u32,
    erros_dec: u32,
    erros_usb: u32,
    ultimo_seq: Option<u8>,
    estado: ControllerState,
    dec: Ps5Decoder,
}

static mut M: Medicao = Medicao {
    aquec_fim: u64::MAX,
    fim: 0,
    n: 0,
    total_irq: 0,
    isr_ciclos: 0,
    perdidos: 0,
    duplicados: 0,
    erros_dec: 0,
    erros_usb: 0,
    ultimo_seq: None,
    estado: ControllerState {
        buttons: hid_core::Buttons(0),
        hat: hid_core::Hat::Neutral,
        lx: 0, ly: 0, rx: 0, ry: 0, lt: 0, rt: 0, device_time: 0,
    },
    dec: Ps5Decoder,
};

#[no_mangle]
extern "C" fn isr_xhci() {
    let t1 = tsc();
    let m = unsafe { &mut *addr_of_mut!(M) };
    let x = xhci::get();
    let janela = t1 >= m.aquec_fim && t1 < m.fim;
    x.reconhecer();
    let mut novos = 0;
    while let Some(ev) = x.proximo_evento() {
        let Some((cc, idx, len)) = x.transferencia(&ev) else { continue };
        if cc == 1 || cc == 13 {
            let rep = &x.buffer(idx)[..len];
            let tp = tsc();
            let ok = m.dec.decode(rep, &mut m.estado).is_ok();
            let t2 = tsc();
            if let (true, Some(seq)) = (ok, ps5::sequence(rep)) {
                if let (true, Some(u)) = (janela, m.ultimo_seq) {
                    match seq.wrapping_sub(u) {
                        0 => m.duplicados += 1,
                        d => m.perdidos += d as u32 - 1,
                    }
                }
                m.ultimo_seq = Some(seq);
            }
            if janela {
                if !ok {
                    m.erros_dec += 1;
                }
                if m.n < MAX {
                    unsafe {
                        LAT[m.n] = (t2 - t1) as u32;
                        PARSE[m.n] = (t2 - tp) as u32;
                        SEQ[m.n] = rep.get(7).copied().unwrap_or(0);
                    }
                    m.n += 1;
                }
            }
        } else if janela {
            m.erros_usb += 1;
        }
        x.enfileirar();
        novos += 1;
    }
    x.atualizar_erdp();
    if novos > 0 {
        x.campainha();
    }
    unsafe { write_volatile((LAPIC + 0xB0) as *mut u32, 0) }; // EOI
    if janela {
        m.total_irq += 1;
        m.isr_ciclos += tsc() - t1;
    }
}

// ---------- linha de comando (Multiboot) ----------

fn arg(mbi: u32, chave: &str, padrao: u64) -> u64 {
    if mbi == 0 || unsafe { read_volatile(mbi as *const u32) } & (1 << 2) == 0 {
        return padrao;
    }
    let p = unsafe { read_volatile((mbi + 16) as *const u32) } as *const u8;
    let mut len = 0;
    while len < 512 && unsafe { *p.add(len) } != 0 {
        len += 1;
    }
    let s = unsafe { core::slice::from_raw_parts(p, len) };
    for tok in s.split(|&c| c == b' ') {
        if let Some(v) = tok.strip_prefix(chave.as_bytes()).and_then(|r| r.strip_prefix(b"=")) {
            if let Ok(n) = core::str::from_utf8(v).unwrap_or("").parse() {
                return n;
            }
        }
    }
    padrao
}

// ---------- estatística ----------

struct Fmt2(u64); // ns -> "µs com 2 casas"
impl fmt::Display for Fmt2 {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{:02}", self.0 / 1000, (self.0 % 1000) / 10)
    }
}

struct Stats {
    med: u64,
    media: u64,
    p99: u64,
    min: u64,
    max: u64,
    dp: u64,
}

fn isqrt(v: u128) -> u64 {
    let mut x = v;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + v / x) / 2;
    }
    x as u64
}

/// Ordena `v` (ciclos) e devolve estatísticas em ns.
fn stats(v: &mut [u32], khz: u64) -> Stats {
    let ns = |c: u64| c * 1_000_000 / khz;
    v.sort_unstable();
    let n = v.len() as u64;
    let soma: u64 = v.iter().map(|&c| ns(c as u64)).sum();
    let media = soma / n;
    let var: u128 = v.iter().map(|&c| {
        let d = ns(c as u64) as i128 - media as i128;
        (d * d) as u128
    }).sum::<u128>() / n as u128;
    Stats {
        med: ns(v[v.len() / 2] as u64),
        media,
        p99: ns(v[(v.len() * 99 / 100).min(v.len() - 1)] as u64),
        min: ns(v[0] as u64),
        max: ns(v[v.len() - 1] as u64),
        dp: isqrt(var),
    }
}

// ---------- entrada ----------

#[no_mangle]
extern "C" fn kmain(mbi: u32) -> ! {
    Serial::iniciar();
    println!("\nbaremetal-x86: long mode ok");
    let secs = arg(mbi, "secs", 50).max(2);
    let aquec = arg(mbi, "aquec", 5).min(secs - 1);
    let csv = arg(mbi, "csv", 0) != 0;
    checar_cpu();
    let (khz, fonte) = tsc_khz();
    println!("TSC: {khz} kHz ({fonte})");

    let Some((b, d, f)) = achar_xhci() else {
        println!("ERRO: nenhum xHCI no PCI (falta -device qemu-xhci?)");
        sair(true);
    };
    let id = pci_ler(b, d, f, 0);
    println!("xHCI em {b:02x}:{d:02x}.{f}, id {:04x}:{:04x}", id & 0xFFFF, id >> 16);
    let cmd = pci_ler(b, d, f, 0x04);
    pci_escrever(b, d, f, 0x04, (cmd & 0xFFFF) | 0b110); // memória + bus master
    let bar0 = pci_ler(b, d, f, 0x10);
    let mut base = (bar0 & !0xF) as u64;
    if bar0 & 0b110 == 0b100 {
        base |= (pci_ler(b, d, f, 0x14) as u64) << 32;
    }
    if base == 0 || base >= 1 << 32 {
        println!("ERRO: BAR0 {base:#x} fora dos 4 GiB mapeados");
        sair(true);
    }

    let x = xhci::get();
    x.iniciar(base, khz);
    let dev = x.enumerar();
    println!(
        "dispositivo {:04x}:{:04x} na porta {} (velocidade {}), interface {}, endpoint {:#04x}, {} bytes, bInterval {}",
        dev.vid, dev.pid, dev.porta, dev.velocidade, dev.interface, dev.endpoint, dev.mps, dev.b_interval
    );
    if (dev.vid, dev.pid) != (0x054c, 0x0ce6) {
        println!("AVISO: não é um DualSense (054c:0ce6); os relatórios vão falhar na decodificação");
    }

    let apic = iniciar_interrupcoes();
    ligar_msi(b, d, f, VETOR_XHCI, apic);
    for _ in 0..8 {
        x.enfileirar();
    }

    let m = unsafe { &mut *addr_of_mut!(M) };
    let inicio = tsc();
    m.aquec_fim = inicio + aquec * khz * 1000;
    m.fim = inicio + secs * khz * 1000;
    println!("medindo {secs} s ({aquec} s de aquecimento descartados)...");
    x.ligar_irq();
    x.campainha();
    unsafe { asm!("sti") }; // sem `nomem`: barreira de memória para o compilador
    while tsc() < m.fim {
        core::hint::spin_loop();
    }
    unsafe { asm!("cli") };
    x.desligar_irq();

    // ---------- resultados ----------
    let m = unsafe { &mut *addr_of_mut!(M) };
    let n = m.n;
    if n == 0 {
        println!("ERRO: nenhum relatório recebido na janela de medição");
        sair(true);
    }
    let lat = unsafe { &mut (&mut *addr_of_mut!(LAT))[..n] };
    let parse = unsafe { &mut (&mut *addr_of_mut!(PARSE))[..n] };
    if csv {
        println!("CSV seq,l_ns,parse_ns");
        let seq = unsafe { &(&*addr_of!(SEQ))[..n] };
        for i in 0..n {
            println!("CSV {},{},{}", seq[i], lat[i] as u64 * 1_000_000 / khz, parse[i] as u64 * 1_000_000 / khz);
        }
    }
    let janela_ns = (m.fim - m.aquec_fim) * 1_000_000 / khz;
    let taxa10 = n as u64 * 10_000_000_000 / janela_ns; // Hz x 10
    let cpu = m.isr_ciclos as u128 * 1_000_000 / (m.fim - m.aquec_fim) as u128; // % x 10^4
    let l = stats(lat, khz);
    let p = stats(parse, khz);

    println!("=== resultado bare-metal ===");
    println!("relatórios medidos: {n}, interrupções: {}, taxa: {}.{} Hz", m.total_irq, taxa10 / 10, taxa10 % 10);
    println!(
        "perdidos: {}, duplicados: {}, erros de decodificação: {}, erros USB: {}",
        m.perdidos, m.duplicados, m.erros_dec, m.erros_usb
    );
    println!(
        "L = T2 - T1 (µs): mediana {} média {} p99 {} mínimo {} máximo {} desvio {}",
        Fmt2(l.med), Fmt2(l.media), Fmt2(l.p99), Fmt2(l.min), Fmt2(l.max), Fmt2(l.dp)
    );
    println!("parser (µs): mediana {} p99 {} máximo {}", Fmt2(p.med), Fmt2(p.p99), Fmt2(p.max));
    println!("CPU no tratador de interrupção: {}.{:04}%", cpu / 10_000, cpu % 10_000);
    println!(
        "RESUMO n={n} taxa={}.{} perdidos={} dup={} erros={} L_med={} L_media={} L_p99={} L_min={} L_max={} L_dp={} parser_med={} parser_p99={} parser_max={} cpu={}.{:04}",
        taxa10 / 10, taxa10 % 10, m.perdidos, m.duplicados, m.erros_dec + m.erros_usb,
        Fmt2(l.med), Fmt2(l.media), Fmt2(l.p99), Fmt2(l.min), Fmt2(l.max), Fmt2(l.dp),
        Fmt2(p.med), Fmt2(p.p99), Fmt2(p.max), cpu / 10_000, cpu % 10_000
    );
    sair(false)
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    println!("PANIC: {info}");
    sair(true)
}
