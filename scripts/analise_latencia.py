#!/usr/bin/env python3
"""Latência de entrega L = T2 - T1 no Linux (artigo, seção 4.3.3).

Uso: analise_latencia.py [--aquec 5] DIR [DIR ...]
Cada DIR é uma rodada com t1.txt (bpftrace, um instante em ns por linha) e hid.csv
(`hidctl bench`: seq,t_read_ns,t_done_ns). Imprime uma linha por rodada e o agregado.

Cada interrupção é associada ao relatório cuja janela (do relatório anterior até este)
a contém. Contam-se à parte os relatórios sem interrupção (sem_irq), com mais de uma
(ambiguo) e os perdidos pelo contador de sequência (byte 7). Nenhum valor extremo é removido.
"""
import bisect
import math
import statistics
import sys
from pathlib import Path


def rodada(d, aquec_ns):
    t1 = sorted(int(x) for x in (d / "t1.txt").read_text().split())
    rep = [tuple(map(int, l.split(","))) for l in (d / "hid.csv").read_text().splitlines()[1:]]
    perdidos = sum(((b[0] - a[0]) & 255) - 1 for a, b in zip(rep, rep[1:]) if (b[0] - a[0]) & 255)
    lat, parse, sem_irq, ambiguo = [], [], 0, 0
    for i in range(1, len(rep)):
        _, t2, done = rep[i]
        if t2 < rep[0][1] + aquec_ns:
            continue
        n = bisect.bisect_right(t1, t2) - bisect.bisect_right(t1, rep[i - 1][1])
        if n == 0:
            sem_irq += 1
        elif n > 1:
            ambiguo += 1
        else:
            lat.append((t2 - t1[bisect.bisect_right(t1, t2) - 1]) / 1000)
            parse.append((done - t2) / 1000)
    return lat, parse, sem_irq, ambiguo, perdidos


def resumo(nome, v):
    if not v:
        return f"{nome}: sem amostras"
    v = sorted(v)
    p99 = v[math.ceil(0.99 * len(v)) - 1]
    return (f"{nome}: n={len(v)} media={statistics.fmean(v):.2f} mediana={statistics.median(v):.2f} "
            f"p99={p99:.2f} dp={statistics.pstdev(v):.2f} min={v[0]:.2f} max={v[-1]:.2f}")


def main():
    args = sys.argv[1:]
    aquec = 5.0
    if args[:1] == ["--aquec"]:
        aquec, args = float(args[1]), args[2:]
    dirs = [Path(a) for a in args]
    if not dirs:
        sys.exit(__doc__)
    tl, tp = [], []
    for d in dirs:
        lat, parse, sem_irq, ambiguo, perdidos = rodada(d, int(aquec * 1e9))
        tl += lat
        tp += parse
        print(f"{d.name}: validos={len(lat)} sem_irq={sem_irq} ambiguo={ambiguo} perdidos={perdidos} "
              f"mediana_us={statistics.median(lat) if lat else float('nan'):.2f}")
    print(resumo("L_us", tl))
    print(resumo("parser_us", tp))


if __name__ == "__main__":
    main()
