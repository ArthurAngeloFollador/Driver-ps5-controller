#!/usr/bin/env bash
# Compila o driver bare-metal e roda uma rodada de medição no QEMU/KVM com o DualSense.
# Desligue a VM Linux antes: só uma VM por vez fica com o controle.
#
# Variáveis (opcionais):
#   SECS=50     duração total da rodada, aquecimento incluído (igual ao --secs do Linux)
#   AQUEC=5     segundos iniciais descartados
#   CSV=1       imprime também uma linha "CSV seq,l_ns,parse_ns" por relatório
#   SO_COMPILAR=1   só gera target/kernel32.elf
set -euo pipefail
cd "$(dirname "$0")"

cargo build --release
# O -kernel do QEMU só aceita Multiboot em ELF32; o código 64 bits vai junto.
objcopy -I elf64-x86-64 -O elf32-i386 \
    target/x86_64-unknown-none/release/baremetal-x86 target/kernel32.elf
[[ -n "${SO_COMPILAR:-}" ]] && exit 0

set +e
qemu-system-x86_64 \
    -enable-kvm -cpu host,migratable=no,+invtsc -smp 1 -m 512M \
    -kernel target/kernel32.elf \
    -append "secs=${SECS:-50} aquec=${AQUEC:-5} csv=${CSV:-0}" \
    -device qemu-xhci \
    -device usb-host,vendorid=0x054c,productid=0x0ce6 \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -serial stdio -display none -no-reboot
rc=$?
set -e

# isa-debug-exit: 1 = sucesso, 3 = falha; 0 = triple fault.
case $rc in
    1) echo "[ok]" ;;
    3) echo "[falha no kernel]"; exit 1 ;;
    *) echo "[QEMU saiu com $rc]"; exit 1 ;;
esac
