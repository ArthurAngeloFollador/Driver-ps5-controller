#!/usr/bin/env bash
# Inicia a VM Linux do experimento (artigo, seção 4.3.1): QEMU/KVM, 4 vCPUs, 4 GB de RAM,
# xHCI virtual (qemu-xhci) com o DualSense (054c:0ce6) repassado do computador físico.
# A VM é acessada por SSH na porta 2222:  ssh -p 2222 usuario@localhost
# Desligue a VM bare-metal antes: só uma VM por vez fica com o controle.
#
# Uso: DISCO=/caminho/ubuntu-24.04.5.qcow2 scripts/vm-linux.sh
set -euo pipefail
: "${DISCO:?defina DISCO com a imagem (30 GB) do Ubuntu Server 24.04.5 com o kernel 6.18.55}"

exec qemu-system-x86_64 \
    -enable-kvm -cpu host -smp 4 -m 4G \
    -drive file="$DISCO",if=virtio \
    -device qemu-xhci \
    -device usb-host,vendorid=0x054c,productid=0x0ce6 \
    -nic user,hostfwd=tcp:127.0.0.1:2222-:22 \
    -display none -serial mon:stdio
