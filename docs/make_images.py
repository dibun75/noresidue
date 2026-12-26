"""Writes docs/reset-light.svg and docs/reset-dark.svg.

    python3 docs/make_images.py      # from the workspace root
"""

THEMES = {
    "light": dict(paper="#f7f8f6", ink="#1b211e", quiet="#5f6b65", rule="#cfd6d1", page="#e4e8e5", clean="#16794a", dirty="#d98a1f"),
    "dark": dict(paper="#121614", ink="#dfe5e1", quiet="#8d9a93", rule="#39423d", page="#252c28", clean="#58c48d", dirty="#e0a04a"),
}
DIRTY = {2, 9, 10, 17}
STEPS = [
    ("Snapshot", ["Copy RAM and all registers.", "Make every page read-only."], "clean"),
    ("Run", ["The first store to a page stops the", "guest. Note the page, let it go on."], "dirty"),
    ("Reset", ["Copy back only the noted pages.", "Clear cached code and translations.", "Write all registers back."], "restored"),
]
WIDTH, HEIGHT, COLUMN = 960, 330, 300


def grid(x, y, state, c):
    out = []
    for n in range(24):
        px, py = x + n % 8 * 30, y + n // 8 * 30
        touched = n in DIRTY
        if state == "clean" or not touched:
            style = f'fill="{c["page"]}"'
        elif state == "dirty":
            style = f'fill="{c["dirty"]}"'
        else:
            style = f'fill="{c["page"]}" stroke="{c["clean"]}" stroke-width="2.5"'
        out.append(f'<rect x="{px}" y="{py}" width="25" height="25" rx="3" {style}/>')
    return out


def diagram(c):
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" width="{WIDTH}" height="{HEIGHT}" role="img" '
        'aria-label="A snapshot copies RAM and registers. A run marks the pages it writes. A reset copies only those back, then the next run starts." '
        'font-family="system-ui, -apple-system, Segoe UI, sans-serif">',
        f'<defs><marker id="a" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="8" markerHeight="8" orient="auto"><path d="M0 0 8 4 0 8z" fill="{c["quiet"]}"/></marker></defs>',
        f'<rect width="{WIDTH}" height="{HEIGHT}" rx="12" fill="{c["paper"]}"/>',
    ]
    for n, (title, lines, state) in enumerate(STEPS):
        x = 45 + n * (COLUMN + 15)
        out.append(f'<text x="{x}" y="50" font-size="20" font-weight="650" fill="{c["ink"]}">{title}</text>')
        out += grid(x, 70, state, c)
        for row, line in enumerate(lines):
            out.append(f'<text x="{x}" y="{188 + row * 21}" font-size="15" fill="{c["quiet"]}">{line}</text>')
        if n < 2:
            out.append(f'<path d="M{x + 247} 112h52" stroke="{c["quiet"]}" stroke-width="2" fill="none" marker-end="url(#a)"/>')
    run, reset = 45 + COLUMN + 15 + 117, 45 + 2 * (COLUMN + 15) + 117
    out.append(f'<path d="M{reset} 246v24q0 10 -10 10H{run + 10}q-10 0 -10 -10V222" stroke="{c["clean"]}" stroke-width="2" fill="none"/>')
    out.append(f'<path d="M{run - 6} 230l6 -9 6 9z" fill="{c["clean"]}"/>')
    out.append(f'<text x="{(run + reset) / 2}" y="303" font-size="15" text-anchor="middle" fill="{c["clean"]}">next input, in microseconds</text>')
    out.append("</svg>\n")
    return "\n".join(out)


for name, colors in THEMES.items():
    with open(f"docs/reset-{name}.svg", "w") as file:
        file.write(diagram(colors))
