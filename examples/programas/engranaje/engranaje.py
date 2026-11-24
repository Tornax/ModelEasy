"""Plugin de ModelEasy: engranaje recto de evolvente.

Lee {"params": {...}} de la entrada estándar y escribe {"add": malla}: el
engranaje con el eje en Y, apoyado en y=0. Caras: top, bottom (con el agujero
como contorno interior), dientes y, si tiene agujero, agujero.
"""

import json
import math
import sys


def perfil(dientes, modulo, presion, muestras):
    """Contorno exterior en el plano XZ, con el ángulo creciente."""
    rp = modulo * dientes / 2
    ra = rp + modulo
    rf = rp - 1.25 * modulo
    rb = rp * math.cos(presion)
    inv = lambda a: math.tan(a) - a
    media = math.pi / (2 * dientes) + inv(presion)  # medio diente en la base
    t_max = math.sqrt((ra / rb) ** 2 - 1)
    t_min = math.sqrt(max((rf / rb) ** 2 - 1, 0.0))
    flanco = []
    for k in range(muestras + 1):
        t = t_min + (t_max - t_min) * k / muestras
        flanco.append((rb * math.sqrt(1 + t * t), t - math.atan(t)))
    puntos = []
    for i in range(dientes):
        centro = 2 * math.pi * i / dientes
        lado = [(r, centro - media + a) for r, a in flanco]
        if rf < rb:
            lado.insert(0, (rf, lado[0][1]))
        otro = [(r, 2 * centro - a) for r, a in reversed(lado)]
        puntos.extend(lado + otro)
    return [(r * math.cos(a), r * math.sin(a)) for r, a in puntos], rf


def main():
    p = json.load(sys.stdin)["params"]
    dientes = int(p["dientes"])
    modulo = float(p["modulo"])
    grosor = float(p["grosor"])
    agujero = float(p["agujero"])
    contorno, rf = perfil(dientes, modulo, math.radians(20), 5)
    if agujero >= rf * 0.95:
        sys.exit(f"el agujero ({agujero} m) no cabe: el pie de los dientes está a {rf:.4f} m del centro")
    n = len(contorno)
    vertices = []
    for y in (0.0, grosor):
        vertices += [[x, y, z] for x, z in contorno]
    abajo, arriba = 0, n
    caras = []
    for i in range(n):
        j = (i + 1) % n
        caras.append({"verts": [abajo + i, arriba + i, arriba + j, abajo + j], "tags": ["dientes"]})
    abajo_cara = {"verts": list(range(abajo, abajo + n)), "tags": ["bottom"]}
    arriba_cara = {"verts": list(reversed(range(arriba, arriba + n))), "tags": ["top"]}
    if agujero > 0:
        # El agujero va como contorno interior de las tapas (al revés que el
        # exterior) y con su pared.
        lados = max(16, min(64, n // 4))
        h = len(vertices)
        for y in (0.0, grosor):
            for i in range(lados):
                a = 2 * math.pi * i / lados
                vertices.append([agujero * math.cos(a), y, agujero * math.sin(a)])
        h_abajo, h_arriba = h, h + lados
        abajo_cara["holes"] = [list(reversed(range(h_abajo, h_abajo + lados)))]
        arriba_cara["holes"] = [list(range(h_arriba, h_arriba + lados))]
        for i in range(lados):
            j = (i + 1) % lados
            caras.append({"verts": [h_abajo + i, h_abajo + j, h_arriba + j, h_arriba + i], "tags": ["agujero"]})
    caras += [abajo_cara, arriba_cara]
    json.dump({"add": {"vertices": vertices, "faces": caras}}, sys.stdout)


main()
