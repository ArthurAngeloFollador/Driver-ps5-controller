/*
 * Script do linker: diz onde cada parte do programa fica na memória.
 *
 * Na máquina "virt" do QEMU a RAM começa em 0x8000_0000, e é para lá que o programa é
 * carregado. Sem sistema operacional, nós mesmos definimos o mapa de memória.
 *
 *   .text   o código executável (começa com o código de partida `_start`)
 *   .rodata dados constantes (inclui os arquivos de teste embutidos e a tabela do CRC)
 *   .data   variáveis globais com valor inicial
 *   .bss    variáveis globais zeradas (o código de partida zera esta região)
 *   .stack  64 KiB para a pilha de chamadas; `_stack_top` é o endereço inicial do `sp`
 */
ENTRY(_start)

MEMORY
{
    RAM (rwx) : ORIGIN = 0x80000000, LENGTH = 32M
}

SECTIONS
{
    .text : ALIGN(4) {
        *(.text.init)
        *(.text .text.*)
    } > RAM

    .rodata : ALIGN(16) {
        *(.srodata .srodata.*)
        *(.rodata .rodata.*)
    } > RAM

    .data : ALIGN(16) {
        *(.sdata .sdata.*)
        *(.data .data.*)
    } > RAM

    .bss (NOLOAD) : ALIGN(16) {
        _sbss = .;
        *(.sbss .sbss.*)
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(16);
        _ebss = .;
    } > RAM

    .stack (NOLOAD) : ALIGN(16) {
        . += 64K;
        _stack_top = .;
    } > RAM

    /DISCARD/ : { *(.eh_frame .eh_frame_hdr) *(.comment) }
}
