/* Entrada Multiboot 1 (QEMU -kernel): começa em modo protegido 32 bits,
   monta paginação identidade dos primeiros 4 GiB (páginas de 2 MiB),
   entra em long mode e chama kmain. */

.section .multiboot, "a"
.align 4
    .long 0x1BADB002            /* magic */
    .long 0                     /* flags */
    .long -0x1BADB002           /* checksum */

.section .bss, "aw", @nobits
.align 4096
pml4:         .skip 4096
pdpt:         .skip 4096
pd:           .skip 4096 * 4    /* 4 tabelas = 4 GiB */
stack_bottom: .skip 65536
stack_top:

.section .rodata, "a"
.align 8
gdt64:
    .quad 0
    .quad 0x00AF9A000000FFFF    /* código 64 bits, anel 0 */
gdt64_ptr:
    .word gdt64_ptr - gdt64 - 1
    .long gdt64

.section .text, "ax"
.code32
.global _start
_start:
    cli
    mov esp, offset stack_top

    /* PML4[0] -> PDPT */
    mov eax, offset pdpt
    or eax, 3
    mov dword ptr [pml4], eax

    /* PDPT[0..4] -> PD0..PD3 */
    xor ecx, ecx
.Lpdpt:
    mov eax, ecx
    shl eax, 12
    add eax, offset pd
    or eax, 3
    mov dword ptr [pdpt + ecx * 8], eax
    inc ecx
    cmp ecx, 4
    jne .Lpdpt

    /* 2048 páginas de 2 MiB; 3 a 4 GiB (MMIO) sem cache */
    xor ecx, ecx
.Lpd:
    mov eax, ecx
    shl eax, 21
    or eax, 0x83                /* presente, escrita, 2 MiB */
    cmp ecx, 1536
    jb .Lpd_cache
    or eax, 0x18                /* PWT | PCD */
.Lpd_cache:
    mov dword ptr [pd + ecx * 8], eax
    inc ecx
    cmp ecx, 2048
    jne .Lpd

    mov eax, offset pml4
    mov cr3, eax

    mov eax, cr4
    or eax, 0x620               /* PAE | OSFXSR | OSXMMEXCPT */
    mov cr4, eax

    mov ecx, 0xC0000080         /* EFER */
    rdmsr
    or eax, 0x100               /* LME */
    wrmsr

    mov eax, cr0
    and eax, 0xFFFFFFFB         /* limpa EM */
    or eax, 0x80000003          /* PG | MP | PE */
    mov cr0, eax

    lgdt [gdt64_ptr]
    mov eax, offset long_mode
    push 0x08
    push eax
    retf

.code64
long_mode:
    xor eax, eax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    mov rsp, offset stack_top
    mov edi, ebx                /* ponteiro da Multiboot info */
    call kmain
.Lhalt:
    hlt
    jmp .Lhalt

/* Stubs de interrupção: salvam os registradores que o Rust pode sujar e chamam o tratador. */
.global isr_xhci_stub
isr_xhci_stub:
    push rax
    push rcx
    push rdx
    push rsi
    push rdi
    push r8
    push r9
    push r10
    push r11
    call isr_xhci
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rax
    iretq

.global isr_padrao_stub
isr_padrao_stub:
    cli
    mov rdi, rsp
    call isr_padrao

.global isr_espuria_stub
isr_espuria_stub:
    iretq
