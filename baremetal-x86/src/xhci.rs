//! Driver xHCI mínimo: um controlador, um dispositivo, um endpoint de interrupção IN.
//! Suficiente para o DualSense no qemu-xhci. Sem hubs, sem hot-plug, sem scratchpad.

use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use crate::{println, sair, tsc};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Trb {
    pub p: u64,
    pub s: u32,
    pub c: u32,
}
const TRB0: Trb = Trb { p: 0, s: 0, c: 0 };

const CMD_N: usize = 64;
const EP0_N: usize = 64;
pub const INT_N: usize = 16; // 15 TRBs úteis + Link
const EVT_N: usize = 256;
pub const REPORT_MAX: usize = 64;

// Tipos de TRB
const T_NORMAL: u32 = 1;
const T_SETUP: u32 = 2;
const T_DATA: u32 = 3;
const T_STATUS: u32 = 4;
const T_LINK: u32 = 6;
const T_ENABLE_SLOT: u32 = 9;
const T_ADDRESS: u32 = 11;
const T_CONFIG_EP: u32 = 12;
const T_TRANSFER: u32 = 32;
const T_CMD_DONE: u32 = 33;

/// Memória vista pelo controlador (DMA). Mapeamento identidade: endereço virtual = físico.
/// Alinhada em 64 KiB para nenhum anel cruzar a fronteira de 64 KiB; campos múltiplos de 64 bytes.
#[repr(C, align(65536))]
struct Dma {
    dcbaa: [u64; 256],
    out_ctx: [u8; 2048],
    in_ctx: [u8; 4096],
    cmd: [Trb; CMD_N],
    ep0: [Trb; EP0_N],
    int: [Trb; INT_N],
    evt: [Trb; EVT_N],
    erst: [u64; 8],
    ctrl: [u8; 1024],
    bufs: [[u8; REPORT_MAX]; INT_N],
}

static mut DMA: Dma = Dma {
    dcbaa: [0; 256],
    out_ctx: [0; 2048],
    in_ctx: [0; 4096],
    cmd: [TRB0; CMD_N],
    ep0: [TRB0; EP0_N],
    int: [TRB0; INT_N],
    evt: [TRB0; EVT_N],
    erst: [0; 8],
    ctrl: [0; 1024],
    bufs: [[0; REPORT_MAX]; INT_N],
};

fn dma() -> &'static mut Dma {
    unsafe { &mut *addr_of_mut!(DMA) }
}
fn pa<T>(p: &T) -> u64 {
    p as *const T as u64
}

unsafe fn r32(a: u64) -> u32 {
    read_volatile(a as *const u32)
}
unsafe fn w32(a: u64, v: u32) {
    write_volatile(a as *mut u32, v)
}
unsafe fn w64(a: u64, v: u64) {
    w32(a, v as u32);
    w32(a + 4, (v >> 32) as u32);
}
unsafe fn escrever_trb(slot: &mut Trb, t: Trb) {
    write_volatile(&mut slot.p, t.p);
    write_volatile(&mut slot.s, t.s);
    write_volatile(&mut slot.c, t.c); // ciclo por último: entrega o TRB ao controlador
}

pub struct Dispositivo {
    pub vid: u16,
    pub pid: u16,
    pub porta: u32,
    pub velocidade: u32,
    pub interface: u8,
    pub endpoint: u8,
    pub mps: u16,
    pub b_interval: u8,
}

pub struct Xhci {
    op: u64,
    rt: u64,
    db: u64,
    cs: usize,
    max_portas: u32,
    tsc_khz: u64,
    cmd_i: usize,
    ep0_i: usize,
    evt_i: usize,
    evt_ccs: u32,
    int_i: usize,
    int_pcs: u32,
    pub slot: u32,
    pub dci: u32,
}

pub static mut XHCI: Xhci = Xhci {
    op: 0, rt: 0, db: 0, cs: 32, max_portas: 0, tsc_khz: 0,
    cmd_i: 0, ep0_i: 0, evt_i: 0, evt_ccs: 1, int_i: 0, int_pcs: 1, slot: 0, dci: 0,
};

pub fn get() -> &'static mut Xhci {
    unsafe { &mut *addr_of_mut!(XHCI) }
}

impl Xhci {
    /// Reset, anéis de comando e de evento, Run.
    pub fn iniciar(&mut self, base: u64, tsc_khz: u64) {
        let d = dma();
        self.tsc_khz = tsc_khz;
        unsafe {
            let cap = r32(base);
            self.op = base + (cap & 0xFF) as u64;
            self.db = base + (r32(base + 0x14) & !0x3) as u64;
            self.rt = base + (r32(base + 0x18) & !0x1F) as u64;
            self.cs = if r32(base + 0x10) & (1 << 2) != 0 { 64 } else { 32 };
            let hcs1 = r32(base + 4);
            self.max_portas = hcs1 >> 24;
            let hcs2 = r32(base + 8);
            let scratch = ((hcs2 >> 21) & 0x1F) << 5 | (hcs2 >> 27);
            println!(
                "HCIVERSION {:#06x}, slots {}, portas {}, contexto {} bytes, scratchpad {}",
                cap >> 16, hcs1 & 0xFF, self.max_portas, self.cs, scratch
            );
            if scratch != 0 {
                println!("ERRO: controlador pede buffers de scratchpad (não suportado)");
                sair(true);
            }

            let op = self.op;
            w32(op, r32(op) & !1);
            self.esperar("HCHalted", || r32(op + 4) & 1 != 0);
            w32(op, 1 << 1);
            self.esperar("reset", || r32(op) & (1 << 1) == 0 && r32(op + 4) & (1 << 11) == 0);

            w32(op + 0x38, hcs1 & 0xFF); // CONFIG.MaxSlotsEn
            w64(op + 0x30, pa(&d.dcbaa));
            w64(op + 0x18, pa(&d.cmd) | 1); // CRCR, RCS = 1

            d.erst[0] = pa(&d.evt);
            d.erst[1] = EVT_N as u64;
            let ir = self.rt + 0x20; // interruptor 0
            w32(ir + 0x08, 1); // ERSTSZ
            w64(ir + 0x18, pa(&d.evt)); // ERDP
            w64(ir + 0x10, pa(&d.erst)); // ERSTBA
            w32(ir + 0x04, 0); // IMOD = 0: sem moderação de interrupção
            w32(ir, 1); // IMAN: limpa IP, IE = 0 por enquanto

            w32(op, 1); // Run
            self.esperar("Run", || r32(op + 4) & 1 == 0);
        }
    }

    fn esperar(&self, oque: &str, mut ok: impl FnMut() -> bool) {
        let fim = tsc() + 2_000 * self.tsc_khz.max(1_000); // ~2 s
        while !ok() {
            if tsc() > fim {
                println!("ERRO: tempo esgotado esperando {oque}");
                sair(true);
            }
            core::hint::spin_loop();
        }
    }

    // ---------- anel de eventos ----------

    pub fn proximo_evento(&mut self) -> Option<Trb> {
        let e = &dma().evt[self.evt_i];
        let c = unsafe { read_volatile(&e.c) };
        if c & 1 != self.evt_ccs {
            return None;
        }
        let t = unsafe { Trb { p: read_volatile(&e.p), s: read_volatile(&e.s), c } };
        self.evt_i += 1;
        if self.evt_i == EVT_N {
            self.evt_i = 0;
            self.evt_ccs ^= 1;
        }
        Some(t)
    }

    pub fn atualizar_erdp(&self) {
        let p = pa(&dma().evt[self.evt_i]) | (1 << 3); // EHB
        unsafe { w64(self.rt + 0x20 + 0x18, p) };
    }

    fn esperar_evento(&mut self, tipo: u32, oque: &str) -> Trb {
        let fim = tsc() + 2_000 * self.tsc_khz.max(1_000);
        loop {
            while let Some(t) = self.proximo_evento() {
                self.atualizar_erdp();
                if (t.c >> 10) & 0x3F == tipo {
                    return t;
                }
            }
            if tsc() > fim {
                println!("ERRO: tempo esgotado esperando {oque}");
                sair(true);
            }
            core::hint::spin_loop();
        }
    }

    // ---------- comandos ----------

    fn comando(&mut self, t: Trb, nome: &str) -> Trb {
        let d = dma();
        unsafe { escrever_trb(&mut d.cmd[self.cmd_i], Trb { c: t.c | 1, ..t }) };
        self.cmd_i += 1;
        assert!(self.cmd_i < CMD_N);
        unsafe { w32(self.db, 0) };
        let ev = self.esperar_evento(T_CMD_DONE, nome);
        let cc = ev.s >> 24;
        if cc != 1 {
            println!("ERRO: comando {nome} falhou, código {cc}");
            sair(true);
        }
        ev
    }

    // ---------- transferências de controle (EP0) ----------

    fn ep0_push(&mut self, t: Trb) {
        let d = dma();
        unsafe { escrever_trb(&mut d.ep0[self.ep0_i], Trb { c: t.c | 1, ..t }) };
        self.ep0_i += 1;
        assert!(self.ep0_i < EP0_N);
    }

    /// Requisição de controle. Dados (se houver) ficam em `dma().ctrl`.
    fn controle(&mut self, bm: u8, req: u8, valor: u16, indice: u16, len: u16, nome: &str) {
        let setup = bm as u64 | (req as u64) << 8 | (valor as u64) << 16 | (indice as u64) << 32 | (len as u64) << 48;
        let entrada = bm & 0x80 != 0;
        let trt = if len == 0 { 0 } else if entrada { 3 } else { 2 };
        self.ep0_push(Trb { p: setup, s: 8, c: T_SETUP << 10 | 1 << 6 | trt << 16 });
        if len > 0 {
            self.ep0_push(Trb { p: pa(&dma().ctrl), s: len as u32, c: T_DATA << 10 | (entrada as u32) << 16 });
        }
        let dir_status = if len > 0 && entrada { 0 } else { 1 };
        self.ep0_push(Trb { p: 0, s: 0, c: T_STATUS << 10 | dir_status << 16 | 1 << 5 });
        unsafe { w32(self.db + 4 * self.slot as u64, 1) };
        let ev = self.esperar_evento(T_TRANSFER, nome);
        let cc = ev.s >> 24;
        if cc != 1 && cc != 13 {
            println!("ERRO: {nome} falhou, código {cc}");
            sair(true);
        }
    }

    // ---------- contextos ----------

    fn ctx_in(&self, i: usize) -> *mut u32 {
        // 0 = controle de entrada, 1 = slot, 1 + dci = endpoint
        unsafe { (addr_of_mut!(DMA.in_ctx) as *mut u8).add(i * self.cs) as *mut u32 }
    }

    fn limpar_ctx_in(&self) {
        dma().in_ctx = [0; 4096];
    }

    unsafe fn set(p: *mut u32, dw: usize, v: u32) {
        write_volatile(p.add(dw), v);
    }

    // ---------- enumeração ----------

    /// Reseta a primeira porta com dispositivo, endereça, lê descritores e configura
    /// o primeiro endpoint de interrupção IN da primeira interface HID.
    pub fn enumerar(&mut self) -> Dispositivo {
        let d = dma();
        let mut porta = 0;
        for p in 1..=self.max_portas {
            if unsafe { r32(self.portsc(p)) } & 1 != 0 {
                porta = p;
                break;
            }
        }
        if porta == 0 {
            println!("ERRO: nenhum dispositivo nas portas (o DualSense foi repassado?)");
            sair(true);
        }

        // Reset da porta. Bits RW1C (17..23) e PED (1) escritos como 0 para não mexer neles.
        let pr = self.portsc(porta);
        let manter = |v: u32| v & !(1 << 1) & !(0x7F << 17);
        unsafe {
            w32(pr, manter(r32(pr)) | 1 << 4);
            self.esperar("reset da porta", || r32(pr) & (1 << 21) != 0);
            w32(pr, manter(r32(pr)) | 1 << 21 | 1 << 17);
        }
        let v = unsafe { r32(pr) };
        if v & (1 << 1) == 0 {
            println!("ERRO: porta {porta} não habilitou depois do reset, PORTSC {v:#010x}");
            sair(true);
        }
        let vel = (v >> 10) & 0xF;
        let mps0: u32 = match vel {
            4 => 512,
            2 => 8,
            _ => 64,
        };

        let ev = self.comando(Trb { p: 0, s: 0, c: T_ENABLE_SLOT << 10 }, "Enable Slot");
        self.slot = ev.c >> 24;
        d.dcbaa[self.slot as usize] = pa(&d.out_ctx);

        // Address Device: slot + EP0
        self.limpar_ctx_in();
        unsafe {
            Self::set(self.ctx_in(0), 1, 0b11);
            let s = self.ctx_in(1);
            Self::set(s, 0, vel << 20 | 1 << 27);
            Self::set(s, 1, porta << 16);
            let e = self.ctx_in(2);
            Self::set(e, 1, 3 << 1 | 4 << 3 | mps0 << 16);
            let tr = pa(&d.ep0) | 1;
            Self::set(e, 2, tr as u32);
            Self::set(e, 3, (tr >> 32) as u32);
            Self::set(e, 4, 8);
        }
        let ic = self.ctx_in(0) as u64;
        self.comando(Trb { p: ic, s: 0, c: T_ADDRESS << 10 | self.slot << 24 }, "Address Device");

        // Descritores
        self.controle(0x80, 6, 0x0100, 0, 18, "GET_DESCRIPTOR(dispositivo)");
        let vid = u16::from_le_bytes([d.ctrl[8], d.ctrl[9]]);
        let pid = u16::from_le_bytes([d.ctrl[10], d.ctrl[11]]);
        self.controle(0x80, 6, 0x0200, 0, 9, "GET_DESCRIPTOR(configuração)");
        let total = u16::from_le_bytes([d.ctrl[2], d.ctrl[3]]).min(1024);
        let cfg_valor = d.ctrl[5];
        self.controle(0x80, 6, 0x0200, 0, total, "GET_DESCRIPTOR(configuração completa)");

        // Procura interface HID (classe 3) e o endpoint de interrupção IN dela.
        let (mut iface, mut classe, mut achado) = (0u8, 0u8, None);
        let mut i = 0usize;
        let cfg = &d.ctrl[..total as usize];
        while i + 2 <= cfg.len() && achado.is_none() {
            let (len, tipo) = (cfg[i] as usize, cfg[i + 1]);
            if len < 2 || i + len > cfg.len() {
                break;
            }
            match tipo {
                4 => {
                    iface = cfg[i + 2];
                    classe = cfg[i + 5];
                }
                5 if classe == 3 && cfg[i + 2] & 0x80 != 0 && cfg[i + 3] & 3 == 3 => {
                    let mps = u16::from_le_bytes([cfg[i + 4], cfg[i + 5]]) & 0x7FF;
                    achado = Some((iface, cfg[i + 2], mps, cfg[i + 6]));
                }
                _ => {}
            }
            i += len;
        }
        let Some((iface, ep, mps, b_interval)) = achado else {
            println!("ERRO: nenhuma interface HID com endpoint de interrupção IN");
            sair(true);
        };
        let mps = mps.min(REPORT_MAX as u16);

        // Configure Endpoint
        self.dci = (ep as u32 & 0xF) * 2 + 1;
        let intervalo = match vel {
            3 | 4 => (b_interval.clamp(1, 16) - 1) as u32,
            _ => (31 - ((b_interval.max(1) as u32) * 8).leading_zeros()).clamp(3, 10),
        };
        unsafe {
            // Link no fim do anel de interrupção (o bit de ciclo é ajustado ao passar por ele).
            let base = pa(&d.int);
            escrever_trb(&mut d.int[INT_N - 1], Trb { p: base, s: 0, c: T_LINK << 10 | 1 << 1 });
        }
        self.limpar_ctx_in();
        unsafe {
            Self::set(self.ctx_in(0), 1, 1 | 1 << self.dci);
            let s = self.ctx_in(1);
            Self::set(s, 0, vel << 20 | self.dci << 27);
            Self::set(s, 1, porta << 16);
            let e = self.ctx_in(1 + self.dci as usize);
            Self::set(e, 0, intervalo << 16);
            Self::set(e, 1, 3 << 1 | 7 << 3 | (mps as u32) << 16);
            let tr = pa(&d.int) | 1;
            Self::set(e, 2, tr as u32);
            Self::set(e, 3, (tr >> 32) as u32);
            Self::set(e, 4, mps as u32 | (mps as u32) << 16);
        }
        let ic = self.ctx_in(0) as u64;
        self.comando(Trb { p: ic, s: 0, c: T_CONFIG_EP << 10 | self.slot << 24 }, "Configure Endpoint");
        self.controle(0x00, 9, cfg_valor as u16, 0, 0, "SET_CONFIGURATION");

        Dispositivo { vid, pid, porta, velocidade: vel, interface: iface, endpoint: ep, mps, b_interval }
    }

    fn portsc(&self, p: u32) -> u64 {
        self.op + 0x400 + 0x10 * (p as u64 - 1)
    }

    // ---------- endpoint de interrupção ----------

    /// Põe um TRB Normal no anel de interrupção (não toca a campainha).
    pub fn enfileirar(&mut self) {
        let d = dma();
        let i = self.int_i;
        let t = Trb { p: pa(&d.bufs[i]), s: REPORT_MAX as u32, c: T_NORMAL << 10 | 1 << 5 | 1 << 2 | self.int_pcs };
        unsafe { escrever_trb(&mut d.int[i], t) };
        self.int_i += 1;
        if self.int_i == INT_N - 1 {
            let l = &mut d.int[INT_N - 1];
            unsafe { write_volatile(&mut l.c, T_LINK << 10 | 1 << 1 | self.int_pcs) };
            self.int_i = 0;
            self.int_pcs ^= 1;
        }
    }

    pub fn campainha(&self) {
        unsafe { w32(self.db + 4 * self.slot as u64, self.dci) };
    }

    /// Se o evento é a conclusão de uma transferência do endpoint de interrupção, devolve
    /// (código de conclusão, índice do buffer, bytes recebidos).
    pub fn transferencia(&self, ev: &Trb) -> Option<(u32, usize, usize)> {
        if (ev.c >> 10) & 0x3F != T_TRANSFER || ev.c >> 24 != self.slot || (ev.c >> 16) & 0x1F != self.dci {
            return None;
        }
        let idx = ((ev.p - pa(&dma().int)) / 16) as usize;
        let resto = (ev.s & 0xFF_FFFF) as usize;
        Some((ev.s >> 24, idx, REPORT_MAX.saturating_sub(resto)))
    }

    pub fn buffer(&self, idx: usize) -> &'static [u8; REPORT_MAX] {
        &dma().bufs[idx]
    }

    /// Reconhece a interrupção no interruptor 0 e no USBSTS.
    pub fn reconhecer(&self) {
        unsafe {
            w32(self.rt + 0x20, 0b11); // IP (RW1C) | IE
            w32(self.op + 4, 1 << 3); // EINT (RW1C)
        }
    }

    pub fn ligar_irq(&self) {
        unsafe {
            w32(self.rt + 0x20, 0b11);
            w32(self.op, r32(self.op) | 1 << 2); // INTE
        }
    }

    pub fn desligar_irq(&self) {
        unsafe {
            w32(self.op, r32(self.op) & !(1 << 2));
            w32(self.rt + 0x20, 0b01);
        }
    }
}
