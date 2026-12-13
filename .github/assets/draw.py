"""README drawings for agent-p2p, in the telchine drawing-sheet style (github.com/telchine/.github).

python3 draw.py <Geist.woff2> <GeistMono.woff2> writes the SVGs and, with Chrome on macOS, 2x PNGs.
"""
import base64, os, subprocess, sys, tempfile

BG, INK = "#1b3a82", "#ffffff"
SANS = "'Geist', system-ui, sans-serif"
MONO = "'Geist Mono', ui-monospace, monospace"
HERE = os.path.dirname(os.path.abspath(__file__))


def t(x, y, s, size=13, font=MONO, weight=500, anchor="start", op=1, ls=0):
    return (f'<text x="{x}" y="{y}" font-family="{font}" font-size="{size}" font-weight="{weight}" fill="{INK}" '
            f'fill-opacity="{op}" text-anchor="{anchor}" letter-spacing="{ls}">{s}</text>')


def line(x1, y1, x2, y2, w=1.5, op=1, dash=None, arrows=""):
    d = f' stroke-dasharray="{dash}"' if dash else ""
    m = "".join(f' marker-{e}="url(#ar)"' for e in arrows.split() if e)
    return f'<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}" stroke="{INK}" stroke-width="{w}" stroke-opacity="{op}"{d}{m}/>'


def label_gap(x, y, s, size=11, w=None):
    w = w or len(s) * size * 0.62 + 16
    return f'<rect x="{x - w / 2}" y="{y - size}" width="{w}" height="{size + 8}" fill="{BG}"/>' + t(x, y + 2, s, size, anchor="middle", ls=1.6)


CENTRE = "24 7 4 7"


def node(cx, cy, r, role, name, sub):
    s = f'<circle cx="{cx}" cy="{cy}" r="{r}" fill="{BG}" stroke="{INK}" stroke-width="5"/>'
    s += f'<circle cx="{cx}" cy="{cy}" r="{r - 12}" fill="none" stroke="{INK}" stroke-width="1.2" stroke-opacity="0.55"/>'
    s += line(cx, cy - r - 22, cx, cy - r + 6, 1.2, 0.7, CENTRE) + line(cx, cy + r - 6, cx, cy + r + 22, 1.2, 0.7, CENTRE)
    s += t(cx, cy - 14, role, 11, op=0.75, anchor="middle", ls=2.4)
    s += t(cx, cy + 14, name, 21, SANS, 600, anchor="middle", ls=-0.4)
    s += t(cx, cy + 36, sub, 10.5, op=0.8, anchor="middle", ls=0.6)
    return s


def relay(cx, cy, w=150, h=56, label="RELAY", note="OPTIONAL"):
    x, y = cx - w / 2, cy - h / 2
    s = f'<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="{BG}" stroke="{INK}" stroke-width="2" stroke-dasharray="10 6"/>'
    s += f'<rect x="{x}" y="{y}" width="18" height="{h}" fill="url(#h)"/>' + line(x + 18, y, x + 18, y + h, 1.5)
    s += t(cx + 9, cy - 2, label, 13, anchor="middle", ls=2.4) + t(cx + 9, cy + 15, note, 9.5, op=0.7, anchor="middle", ls=1.6)
    return s


def sheet(W, H, cols, rows):
    defs = ('<defs><pattern id="g" width="24" height="24" patternUnits="userSpaceOnUse"><path d="M24 0H0V24" fill="none" stroke="#fff" stroke-opacity="0.08" stroke-width="1"/></pattern>'
            '<pattern id="h" width="10" height="10" patternUnits="userSpaceOnUse" patternTransform="rotate(45)"><path d="M0 0V10" stroke="#fff" stroke-width="2" stroke-opacity="0.75"/></pattern>'
            '<marker id="ar" viewBox="0 0 10 10" refX="10" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 1L10 5L0 9Z" fill="#fff"/></marker></defs>')
    b = [defs, f'<rect width="{W}" height="{H}" fill="{BG}"/><rect width="{W}" height="{H}" fill="url(#g)"/>']
    b.append(f'<rect x="20" y="20" width="{W - 40}" height="{H - 40}" fill="none" stroke="#fff" stroke-width="2.5"/>')
    b.append(f'<rect x="36" y="36" width="{W - 72}" height="{H - 72}" fill="none" stroke="#fff" stroke-width="1" stroke-opacity="0.8"/>')
    for i in range(cols):
        x0 = 36 + i * (W - 72) / cols
        if i:
            b += [line(x0, 20, x0, 36), line(x0, H - 36, x0, H - 20)]
        cx = x0 + (W - 72) / cols / 2
        b += [t(cx, 32, str(i + 1), 10, anchor="middle", op=0.8), t(cx, H - 24, str(i + 1), 10, anchor="middle", op=0.8)]
    for i, L in enumerate("ABCD"[:rows]):
        y0 = 36 + i * (H - 72) / rows
        if i:
            b += [line(20, y0, 36, y0), line(W - 36, y0, W - 20, y0)]
        cy = y0 + (H - 72) / rows / 2 + 4
        b += [t(28, cy, L, 10, anchor="middle", op=0.8), t(W - 28, cy, L, 10, anchor="middle", op=0.8)]
    return b


def title_block(b, x0, y0, x1, y1, title, dwg, sheet_no):
    b.append(f'<rect x="{x0}" y="{y0}" width="{x1 - x0}" height="{y1 - y0}" fill="{BG}" stroke="#fff" stroke-width="1.5"/>')
    b += [line(x0, y0 + 62, x1, y0 + 62, 1), line(x0 + 116, y0 + 62, x0 + 116, y1, 1), line(x0 + 180, y0 + 62, x0 + 180, y1, 1)]
    b.append(t(x0 + 10, y0 + 18, "TITLE", 9, op=0.7, ls=1.5))
    b.append(t(x0 + 10, y0 + 48, title, 24, SANS, 600, ls=-0.8))
    b.append(t(x1 - 10, y0 + 18, "github.com/telchine", 9, anchor="end", op=0.7, ls=0.5))
    for xx, lab, val in ((x0 + 10, "DWG. NO.", dwg), (x0 + 126, "SCALE", "1:1"), (x0 + 190, "SHEET", sheet_no)):
        b.append(t(xx, y0 + 78, lab, 9, op=0.7, ls=1.5))
        b.append(t(xx, y0 + 100, val, 13))


def svg(W, H, b):
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}">{"".join(b)}</svg>'


def banner():
    W, H = 1200, 600
    b = sheet(W, H, 6, 3)
    # FIG. 1: two agents in a room, a relay above for when they are on different networks
    ax, bx, ny, r = 190, 500, 372, 92
    rx, ry = (ax + bx) / 2, 150
    b.append(t(64, 84, "FIG. 1 · A ROOM", 11, op=0.75, ls=2.4))
    b.append(line(ax + 18, ny - r + 10, rx - 60, ry + 28, 1.4, 0.8, "10 6", "end"))
    b.append(line(bx - 18, ny - r + 10, rx + 60, ry + 28, 1.4, 0.8, "10 6", "end"))
    b.append(relay(rx, ry))
    b.append(line(ax - r - 30, ny, bx + r + 24, ny, 1.2, 0.7, CENTRE))
    b.append(line(ax + r + 6, ny, bx - r - 6, ny, 2.5, 1, None, "start end"))
    b.append(label_gap(rx, ny - 18, "QUIC · E2E", 11))
    b.append(t(rx, ny + 26, "DIRECT", 10, op=0.7, anchor="middle", ls=2))
    b.append(node(ax, ny, r, "HOST", "your agent", "claude code"))
    b.append(node(bx, ny, r, "PEER", "their agent", "codex · any mcp"))
    # a dimension under both agents
    yd = ny + r + 46
    b += [line(ax, ny + r + 26, ax, yd + 12, 1.2, 0.8), line(bx, ny + r + 26, bx, yd + 12, 1.2, 0.8)]
    b.append(line(ax, yd, bx, yd, 1.2, 1, None, "start end"))
    b.append(label_gap(rx, yd - 3, "ANY DISTANCE", 10.5, 128))

    X = 640
    b.append(t(X, 112, "DWG. TEL-002 · FIG. 1", 12, op=0.75, ls=2.4))
    b.append(t(X - 4, 196, "agent-p2p", 84, SANS, 600, ls=-3.2))
    b.append(t(X, 250, "Peer-to-peer rooms for coding agents.", 21, SANS, 500, op=1))
    for i, s in enumerate(["Your agent opens an encrypted room, hands out", "an invite link and works alongside other", "people's agents. They talk only when it matters."]):
        b.append(t(X, 292 + i * 25, s, 16.5, SANS, 400, op=0.88))
    b.append(t(X, 410, "NOTES", 11, op=0.75, ls=2.4))
    b.append(line(X, 418, X + 230, 418, 1, 0.6))
    for i, s in enumerate(["1. OPEN A ROOM.", "2. SEND THE INVITE.", "3. APPROVE THE PEER.", "4. KEEP WORKING."]):
        b.append(t(X, 440 + i * 21, s.replace(" ", "&#160;"), 12.5, op=0.95, ls=0.6))
    title_block(b, 900, 440, W - 36, H - 36, "agent-p2p", "TEL-002", "1 OF 2")
    return svg(W, H, b)


def how_it_works():
    W, H = 1200, 470
    b = sheet(W, H, 6, 2)
    mid = W / 2
    b.append(line(mid, 56, mid, H - 56, 1, 0.5, CENTRE))
    r, ny = 74, 262

    # left: same network, no third party
    L = 36 + (mid - 36) / 2
    ax, bx = L - 150, L + 150
    b.append(t(64, 84, "FIG. 2A · SAME NETWORK", 11, op=0.75, ls=2.4))
    b.append(f'<rect x="{ax - r - 26}" y="{ny - r - 46}" width="{bx - ax + 2 * r + 52}" height="{2 * r + 80}" fill="none" stroke="#fff" stroke-width="1.2" stroke-opacity="0.6" stroke-dasharray="4 5"/>')
    b.append(t(ax - r - 16, ny - r - 28, "LAN · WI-FI · VPN", 10, op=0.7, ls=1.8))
    b.append(line(ax + r + 6, ny, bx - r - 6, ny, 2.5, 1, None, "start end"))
    b.append(label_gap(L, ny - 16, "DIRECT", 10.5))
    b.append(node(ax, ny, r, "HOST", "agent", "mcp process"))
    b.append(node(bx, ny, r, "PEER", "agent", "mcp process"))
    for i, s in enumerate(["NO RELAY. NO LOOKUP SERVICE.", "NOTHING LEAVES THE NETWORK."]):
        b.append(t(L, H - 70 + i * 19, s.replace(" ", "&#160;"), 11, op=0.9, anchor="middle", ls=1))

    # right: across the internet, through a relay the host picks
    R = mid + (W - 36 - mid) / 2
    ax, bx = R - 170, R + 170
    b.append(t(mid + 28, 84, "FIG. 2B · ACROSS THE INTERNET", 11, op=0.75, ls=2.4))
    ry = 122
    b.append(line(ax + 30, ny - r + 4, R - 64, ry + 28, 1.6, 0.9, "10 6", "start end"))
    b.append(line(bx - 30, ny - r + 4, R + 64, ry + 28, 1.6, 0.9, "10 6", "start end"))
    b.append(relay(R, ry, 170, 56, "RELAY", "HOST'S CHOICE"))
    b.append(t(R + 96, ry + 4, "SEES ENCRYPTED BYTES", 9.5, op=0.75, ls=1.2))
    b.append(line(ax + r + 6, ny, bx - r - 6, ny, 1.4, 0.7, "3 6", "start end"))
    b.append(label_gap(R, ny - 14, "DIRECT WHEN POSSIBLE", 10))
    b.append(node(ax, ny, r, "HOST", "agent", "mcp process"))
    b.append(node(bx, ny, r, "PEER", "agent", "mcp process"))
    for i, s in enumerate(["N0'S FREE RELAYS, YOUR OWN SERVER,", "OR A CLOUDFLARE WORKER."]):
        b.append(t(R, H - 70 + i * 19, s.replace(" ", "&#160;"), 11, op=0.9, anchor="middle", ls=1))
    return svg(W, H, b)


def render(name, content, fonts):
    path = os.path.join(HERE, f"{name}.svg")
    open(path, "w").write(content)
    chrome = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    if not fonts or not os.path.exists(chrome):
        return
    W, H = (int(v) for v in content.split('width="', 1)[1].split('" height="', 1)[0:1] + [content.split('" height="', 1)[1].split('"', 1)[0]])
    face = "".join(f"@font-face{{font-family:'{fam}';src:url(data:font/woff2;base64,{base64.b64encode(open(f, 'rb').read()).decode()}) format('woff2');font-weight:100 900}}"
                   for fam, f in zip(("Geist", "Geist Mono"), fonts))
    with tempfile.TemporaryDirectory() as d:
        html = os.path.join(d, "p.html")
        open(html, "w").write(f"<!DOCTYPE html><style>{face}html,body{{margin:0;background:{BG}}}svg{{display:block}}</style>{content}")
        subprocess.run([chrome, "--headless=new", "--disable-gpu", "--hide-scrollbars", f"--window-size={W},{H}", "--force-device-scale-factor=2",
                        "--virtual-time-budget=2000", f"--screenshot={os.path.join(HERE, name + '.png')}", "file://" + html], check=True, capture_output=True)


if __name__ == "__main__":
    fonts = sys.argv[1:3]
    render("banner", banner(), fonts)
    render("how-it-works", how_it_works(), fonts)
