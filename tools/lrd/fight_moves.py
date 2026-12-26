"""The `fight/` clips: weapon moves made for Sculta, posed from the weapon inwards.

    python -I tools/lrd/fight_moves.py -o fight.sculta          # the mannequin with every clip keyed on it
    python -I tools/lrd/fight_moves.py -o x.sculta --only Longsword_Cut_Down --prop longsword   # to look at one
    python -I tools/lrd/fight_moves.py --check                  # grips, feet, loops and blade contacts

A move says where the hilt is and which way the blade points; the arms, wrists and legs are solved
from that, so both hands stay on the weapon. Original work, CC0 1.0 like the rest of the library.
`pack_motion.py` runs this. Standard library only.

Numbers are metres and degrees on the 1.8 m mannequin, as (side, forward, up): side is the figure's
left, and forward is where it faces. Channels, each a list of (seconds, values):
  hilt  where the main (right) hand grips, measured from the point on the floor under the hips
  blade (yaw, pitch): yaw turns left, pitch 0 points ahead, 90 up, over 90 back over the head
  off   left hand, for one-handed moves; it is carried by the chest, so measure as if standing straight
  gap   how far behind the main hand the left one holds the shaft (below 0: ahead); it may slide
  hips  (side, forward, up, yaw), up as a change from standing
  chest (yaw, pitch, roll), pitch leans forward
  look  (yaw, pitch) of the head
  l, r  feet: (side, forward, yaw, heel, lift), heel in degrees off the floor
"""
import argparse
import math
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FPS = 30
DUEL = 1.8  # metres between the two figures of a Duel_ pair

# --- vectors and rotations (rows of a 3x3) ---


def add(a, b, k=1.0): return tuple(x + y * k for x, y in zip(a, b))
def sub(a, b): return tuple(x - y for x, y in zip(a, b))
def dot(a, b): return sum(x * y for x, y in zip(a, b))
def cross(a, b): return (a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0])
def norm(a): return math.sqrt(dot(a, a))


def unit(a):
    n = norm(a)
    return tuple(x / n for x in a)


def flat(v, d):
    """The part of v square to the unit vector d."""
    return add(v, d, -dot(v, d))


def mul(a, b): return [[sum(a[i][k] * b[k][j] for k in range(3)) for j in range(3)] for i in range(3)]
def turn(m, v): return tuple(dot(r, v) for r in m)
def back(m): return [list(c) for c in zip(*m)]


def rot(axis, deg):
    c, s = math.cos(math.radians(deg)), math.sin(math.radians(deg))
    x, y, z = axis
    return [[c + x * x * (1 - c), x * y * (1 - c) - z * s, x * z * (1 - c) + y * s],
            [y * x * (1 - c) + z * s, c + y * y * (1 - c), y * z * (1 - c) - x * s],
            [z * x * (1 - c) - y * s, z * y * (1 - c) + x * s, c + z * z * (1 - c)]]


X, Y, Z = (1, 0, 0), (0, 1, 0), (0, 0, 1)


def facing(yaw, pitch=0.0, roll=0.0): return mul(rot(Z, yaw), mul(rot(X, pitch), rot(Y, roll)))


def frame(a0, n0, a, n):
    """The turn taking the unit pair (a0, n0) to (a, n)."""
    p, q = (a0, n0, cross(a0, n0)), (a, n, cross(a, n))
    return [[sum(q[k][i] * p[k][j] for k in range(3)) for j in range(3)] for i in range(3)]


def part_way(a, b, u):
    """From turn a, the fraction u of the way to turn b."""
    d = mul(b, back(a))
    c = max(-1.0, min(1.0, (d[0][0] + d[1][1] + d[2][2] - 1) / 2))
    ang = math.degrees(math.acos(c))
    ax = (d[2][1] - d[1][2], d[0][2] - d[2][0], d[1][0] - d[0][1])
    return a if norm(ax) < 1e-9 else mul(rot(unit(ax), ang * u), a)


def euler(m, prev):
    """Degrees (Rz Ry Rx) for m, of the ways to write it the one nearest prev."""
    sy = max(-1.0, min(1.0, -m[2][0]))
    x, y, z = (math.degrees(v) for v in (math.atan2(m[2][1], m[2][2]), math.asin(sy), math.atan2(m[1][0], m[0][0])))
    near = [tuple(v + 360 * round((p - v) / 360) for v, p in zip(c, prev)) for c in ((x, y, z), (x + 180, 180 - y, z + 180))]
    return min(near, key=lambda c: sum(abs(v - p) for v, p in zip(c, prev)))


# --- the mannequin's joints ---

def world(p): return (p[0], -p[1], p[2])  # (side, forward, up) to model axes


MID = (0, 0, 0.92)
CHEST = (0, 0, 1.19)
SWING = 24  # most degrees in a thirtieth of a second an elbow or a fist may roll round
SHOULDER, ELBOW, WRIST = (0.20, 0, 1.42), 0.27, 0.25  # joint, then the two lengths
GRIP = 0.085                                           # wrist to the middle of the fist
HIP, THIGH, SHIN = (0.095, 0, 0.92), 0.42, 0.41
ANKLE, BALL = (0, 0, 0.09), (0, -0.145, 0.025)


def carry(a, b):
    """The shortest turn from direction a to direction b."""
    c = cross(a, b)
    return rot(unit(c), math.degrees(math.atan2(norm(c), dot(a, b)))) if norm(c) > 1e-9 else rot(X, 0)


def ease(was, want, axis, most):
    """`want`, square to axis, but no more than `most` degrees round it from `was`: the (direction, axis) of a frame ago."""
    want = unit(flat(want, axis))
    if was is None:
        return want
    was = unit(flat(turn(carry(was[1], axis), was[0]), axis))
    ang = math.degrees(math.atan2(dot(cross(was, want), axis), dot(was, want)))
    return want if abs(ang) <= most else turn(rot(axis, math.copysign(most, ang)), was)


def limb(root, target, pole, l1, l2, was=None):
    """Two bones from root to target, bent towards pole: the two directions, the hinge
    they turn about (across the plane of the bend) and the point they reach.
    With `was`, the way the joint pointed a frame ago, it swings round no faster than SWING."""
    d = sub(target, root)
    n = min(norm(d), (l1 + l2) * 0.999)
    n = max(n, abs(l1 - l2) + 0.02)
    d = unit(d)
    c = max(-1.0, min(1.0, (l1 * l1 + n * n - l2 * l2) / (2 * l1 * n)))
    p = ease(was, pole, d, SWING * 30 / FPS)
    a = add(tuple(v * c for v in d), p, math.sqrt(1 - c * c))
    mid = add(root, a, l1)
    end = add(root, d, n)
    return a, unit(sub(end, mid)), unit(cross(d, p)), end


def curve(keys, t):
    """Through every key, never past one: it eases in and out where a value turns round or rests."""
    if t <= keys[0][0]:
        return keys[0][1]
    if t >= keys[-1][0]:
        return keys[-1][1]
    k = next(i for i in range(len(keys) - 1) if keys[i + 1][0] > t)
    (t0, a), (t1, b) = keys[k], keys[k + 1]
    h, u = t1 - t0, (t - t0) / (t1 - t0)

    def slope(i, c):
        if i in (0, len(keys) - 1):
            return 0.0
        h0, h1 = keys[i][0] - keys[i - 1][0], keys[i + 1][0] - keys[i][0]
        d0, d1 = (keys[i][1][c] - keys[i - 1][1][c]) / h0, (keys[i + 1][1][c] - keys[i][1][c]) / h1
        return 0.0 if d0 * d1 <= 0 else 3 * (h0 + h1) / ((2 * h1 + h0) / d0 + (h1 + 2 * h0) / d1)

    return tuple(
        (2 * u**3 - 3 * u * u + 1) * p + (u**3 - 2 * u * u + u) * h * slope(k, c) + (3 * u * u - 2 * u**3) * q + (u**3 - u * u) * h * slope(k + 1, c)
        for c, (p, q) in enumerate(zip(a, b)))


# --- moves ---

GUARDS = {
    # Left foot leading, hilt in front of the belly, point at the other's face.
    "Longsword": dict(gap=(0.17,), hilt=(-0.02, 0.33, 1.03), blade=(0, 42), hips=(0, 0, -0.07, -20), chest=(-12, 8, 0), look=(0, 0),
                      l=(0.10, 0.20, 8, 0, 0), r=(-0.13, -0.24, -42, 0, 0)),
    "Greatsword": dict(gap=(0.26,), hilt=(-0.17, 0.20, 1.12), blade=(-150, 58), hips=(0, 0, -0.08, -28), chest=(-26, 6, 0), look=(0, 0),
                       l=(0.13, 0.22, 8, 0, 0), r=(-0.17, -0.25, -48, 0, 0)),
    "Spear": dict(gap=(-0.48,), hilt=(-0.20, 0.02, 1.02), blade=(4, 8), hips=(0, 0, -0.09, -32), chest=(-34, 8, 0), look=(0, 0),
                  l=(0.09, 0.27, 4, 0, 0), r=(-0.12, -0.27, -55, 0, 0)),
    "Sword": dict(hilt=(-0.24, 0.30, 1.05), blade=(12, 48), off=(0.30, 0.24, 1.04), hips=(0, 0, -0.06, -16), chest=(-8, 6, 0), look=(0, 0),
                  l=(0.10, 0.17, 8, 0, 0), r=(-0.13, -0.21, -36, 0, 0)),
}
GUARDS["Shield"] = {**GUARDS["Sword"], "off": (0.07, 0.36, 1.33), "hips": (0, 0, -0.09, -26), "chest": (-20, 9, 0)}
CHANNELS = ("hilt", "blade", "off", "gap", "hips", "chest", "look", "l", "r")
CLIPS, CONTACTS = {}, []
# Seconds a channel is rounded off over, and how far it runs ahead: a blow starts in the hips, then the chest, then the arms.
SOFT = dict(hips=0.055, chest=0.05, look=0.07, hilt=0.032, blade=0.026, off=0.045, gap=0.03)
LEAD = dict(hips=0.055, chest=0.028, look=0.06)
TAPS = [(k / 2, math.exp(-((k / 2) ** 2) / 2)) for k in range(-5, 6)]


def smooth(rows, sigma, loop=False):
    """Rows of numbers, each averaged with its neighbours (sigma in rows)."""
    n, k = len(rows), math.ceil(sigma * 2.5)
    w = [math.exp(-((i / sigma) ** 2) / 2) for i in range(-k, k + 1)]
    at = (lambda i: rows[i % (n - 1)]) if loop else (lambda i: rows[max(0, min(n - 1, i))])
    return [tuple(sum(q * v for q, v in zip(w, vs)) / sum(w) for vs in zip(*(at(i + j) for j in range(-k, k + 1)))) for i in range(n)]


class Clip:
    """Keys are added in time order; a channel left out of a key keeps gliding between its others."""

    def __init__(self, name, guard, start=None):
        self.name, self.g, self.loop, self.length = name, {**GUARDS[guard], **(start or {})}, False, 0.0
        self.exact = [0.0]  # moments whose pose is kept to the millimetre: blades meet there
        self.two, self.shield = "gap" in self.g, guard == "Shield"
        self.keys = {c: [(0.0, tuple(map(float, self.g[c])))] for c in CHANNELS if c in self.g}
        CLIPS[name] = self

    def at(self, t, **values):
        for c, v in values.items():
            last_t, last = self.keys[c][-1]
            v = tuple(map(float, v))
            v = tuple(p if math.isnan(q) else q for p, q in zip(last + (0.0,) * 9, v))
            assert t > last_t and len(v) == len(last), (self.name, c, t)
            self.keys[c].append((t, v))
        self.length = max(self.length, t)
        return self

    def hold(self, t, *channels):
        """These channels (or all) stay as they are until t."""
        return self.at(t, **{c: self.keys[c][-1][1] for c in channels or self.keys if self.keys[c][-1][0] < t - 1e-9})

    def guard(self, t, **values):
        """Back in the guard it began in at t."""
        return self.at(t, **{**{c: self.g[c] for c in self.keys}, **values})

    def play(self, t0, phases):
        for dt, values in phases:
            self.at(round(t0 + dt, 4), **values)
        return self

    def value(self, c, t):
        """The channel, with its corners rounded off: exact at the ends and where blades meet."""
        soft, lead, keys = SOFT.get(c, 0.0), LEAD.get(c, 0.0), self.keys[c]
        if not soft:
            return curve(keys, t)
        if self.loop:
            read = lambda x: curve(keys, x % self.length if self.length else 0.0)
        else:
            near = min(abs(t - e) for e in (*self.exact, self.length))
            soft, lead = min(soft, near * 0.4), lead * min(1.0, near / 0.13)
            read = lambda x: curve(keys, x)
        if soft < 1e-4:
            return read(t)
        v = [0.0] * len(keys[0][1])
        for x, w in TAPS:
            for i, q in enumerate(read(t + lead + x * soft)):
                v[i] += w * q
        v = [q / sum(w for _, w in TAPS) for q in v]
        if not self.loop:  # nobody holds quite still
            alive = min(1.0, near / 0.4) ** 2
            if c == "hilt":
                v[2] += 0.007 * alive * math.sin(2.3 * t)
                v[0] += 0.005 * alive * math.sin(1.7 * t + 1)
            elif c == "chest":
                v[1] += 0.9 * alive * math.sin(2.3 * t + 0.6)
        return tuple(v)

    def placed(self, t, solved): return solved

    def weapon(self, t):
        """Main grip and blade direction, in model axes."""
        h, p = self.value("hilt", t), self.value("hips", t)
        yaw, pitch = (math.radians(v) for v in self.value("blade", t))
        b = (math.sin(yaw) * math.cos(pitch), -math.cos(yaw) * math.cos(pitch), math.sin(pitch))
        return world((h[0] + p[0], h[1] + p[1], h[2] + p[2] - self.g["hips"][2])), b


N = math.nan


def step_r(t0, t1, fwd, yaw=-20):
    """The right foot passes to `fwd`: keys for its lift and landing."""
    return [((t0 + t1) / 2, dict(r=(-0.12, (fwd - 0.24) / 2, yaw, 18, 0.09))), (t1, dict(r=(-0.12, fwd, yaw, 0, 0)))]


def merge(*lists):
    """Join phase lists, combining keys at the same moment."""
    out = {}
    for t, v in (p for ph in lists for p in ph):
        out.setdefault(round(t, 4), {}).update(v)
    return sorted(out.items())


# Each blow: (seconds from its start, channels). The blow lands at the time given in HIT.
HIT = dict(down=0.50, right=0.50, left=0.50, level=0.52, rising=0.46, thrust=0.44)
BLOWS = {
    "down": [(0.30, dict(hilt=(-0.05, 0.10, 1.62), blade=(0, 128), hips=(0, -0.03, -0.03, -24), chest=(-18, -8, 0), look=(0, 4))),
             (0.42, dict(hilt=(-0.03, 0.34, 1.52), blade=(0, 72), hips=(0, 0.11, -0.07, 2), chest=(2, 10, 0))),
             (0.50, dict(hilt=(0, 0.50, 1.26), blade=(0, 14), hips=(0, 0.20, -0.13, 14), chest=(10, 18, 0))),
             (0.58, dict(hilt=(0, 0.45, 1.00), blade=(0, -20), hips=(0, 0.23, -0.16, 18), chest=(12, 24, 0), look=(0, -4))),
             (0.76, dict(hilt=(0, 0.42, 0.95), blade=(0, -26), hips=(0, 0.23, -0.17, 18), chest=(12, 25, 0), look=(0, -4)))],
    "right": [(0.30, dict(hilt=(-0.24, 0.10, 1.46), blade=(-140, 52), hips=(0, -0.03, -0.05, -34), chest=(-38, 2, 4), look=(0, 0))),
              (0.42, dict(hilt=(-0.18, 0.36, 1.38), blade=(-72, 36), hips=(0, 0.11, -0.09, -4), chest=(-6, 10, 0))),
              (0.50, dict(hilt=(-0.02, 0.50, 1.18), blade=(-8, 10), hips=(0, 0.19, -0.13, 14), chest=(16, 16, -4))),
              (0.58, dict(hilt=(0.15, 0.40, 1.00), blade=(56, -18), hips=(0, 0.22, -0.15, 24), chest=(32, 20, -6))),
              (0.76, dict(hilt=(0.21, 0.28, 0.94), blade=(88, -26), hips=(0, 0.22, -0.15, 28), chest=(38, 20, -6), look=(0, 0)))],
    "left": [(0.30, dict(hilt=(0.17, 0.14, 1.42), blade=(140, 52), hips=(0, 0.00, -0.06, 18), chest=(30, 2, -4), look=(0, 0))),
             (0.42, dict(hilt=(0.12, 0.38, 1.34), blade=(72, 36), hips=(0, 0.09, -0.09, 4), chest=(10, 10, 0))),
             (0.50, dict(hilt=(-0.04, 0.50, 1.16), blade=(8, 10), hips=(0, 0.14, -0.12, -12), chest=(-14, 14, 4))),
             (0.58, dict(hilt=(-0.22, 0.38, 0.99), blade=(-56, -18), hips=(0, 0.15, -0.13, -26), chest=(-34, 16, 6))),
             (0.76, dict(hilt=(-0.29, 0.25, 0.94), blade=(-88, -26), hips=(0, 0.15, -0.13, -30), chest=(-40, 16, 6), look=(0, 0)))],
    "level": [(0.32, dict(hilt=(-0.27, 0.10, 1.26), blade=(-138, 8), hips=(0, -0.04, -0.08, -38), chest=(-46, 6, 0), look=(0, 0))),
              (0.44, dict(hilt=(-0.18, 0.38, 1.24), blade=(-66, 4), hips=(0, 0.10, -0.12, -6), chest=(-8, 10, 0))),
              (0.52, dict(hilt=(0.00, 0.48, 1.22), blade=(2, 2), hips=(0, 0.17, -0.15, 14), chest=(18, 12, 0))),
              (0.60, dict(hilt=(0.17, 0.38, 1.22), blade=(68, 4), hips=(0, 0.19, -0.15, 26), chest=(38, 12, 0))),
              (0.80, dict(hilt=(0.23, 0.22, 1.24), blade=(118, 12), hips=(0, 0.19, -0.14, 32), chest=(48, 10, 0), look=(0, 0)))],
    "rising": [(0.28, dict(hilt=(-0.26, 0.10, 0.90), blade=(-128, -34), hips=(0, -0.03, -0.16, -34), chest=(-36, 20, 6), look=(0, 0))),
               (0.39, dict(hilt=(-0.12, 0.38, 0.98), blade=(-46, -22), hips=(0, 0.10, -0.16, -4), chest=(-4, 16, 2))),
               (0.46, dict(hilt=(0.00, 0.50, 1.18), blade=(-4, 14), hips=(0, 0.17, -0.11, 12), chest=(14, 8, -2))),
               (0.56, dict(hilt=(0.09, 0.32, 1.52), blade=(36, 66), hips=(0, 0.19, -0.03, 22), chest=(28, -4, -4))),
               (0.76, dict(hilt=(0.10, 0.24, 1.58), blade=(50, 84), hips=(0, 0.19, -0.03, 24), chest=(30, -6, -4), look=(0, 2)))],
    "thrust": [(0.26, dict(hilt=(-0.20, 0.10, 1.12), blade=(5, 6), hips=(0, -0.07, -0.10, -36), chest=(-40, 6, 0), look=(0, 0))),
               (0.44, dict(hilt=(-0.04, 0.55, 1.26), blade=(0, 3), hips=(0, 0.24, -0.17, 10), chest=(18, 16, 0))),
               (0.60, dict(hilt=(-0.04, 0.56, 1.26), blade=(0, 3), hips=(0, 0.25, -0.18, 12), chest=(20, 17, 0), look=(0, 0)))],
}


def blow(kind, scale=1.0, **shift):
    """A blow, slower by `scale`, with `shift` added to its channels (for another weapon's hold)."""
    return [(t * scale, {c: tuple(p + q for p, q in zip(v, shift[c])) if c in shift else v for c, v in d.items()}) for t, d in BLOWS[kind]]


def single(name, guard, kind, end, step=0.40, scale=1.0, **shift):
    """Guard, one blow with a passing step of the right foot (None: the feet stay), guard again."""
    c = Clip(name, guard)
    hit = HIT[kind] * scale
    feet = step_r(hit * 0.35, hit * 0.98, step) if step is not None else []
    c.play(0, merge(blow(kind, scale, **shift), feet))
    if step is not None:
        c.hold(c.length + 0.04, "r").at(c.length + (end - c.length) * 0.5, r=(-0.13, 0.06, -30, 14, 0.07))
    c.keys["l"].append((c.length, c.keys["l"][-1][1]))
    return c.guard(end)


def idle(name, guard, sway=1.0, length=2.4):
    g = Clip(name, guard)
    g.loop = True
    h, b, p, c = (g.g[k] for k in ("hilt", "blade", "hips", "chest"))
    g.at(length * 0.5, hilt=add(h, (0.01, 0.0, -0.018 * sway)), blade=(b[0] + 2, b[1] - 3 * sway), hips=(p[0] + 0.012, p[1] + 0.01, p[2] - 0.014, p[3] + 1),
         chest=(c[0] + 2, c[1] + 1.5, c[2]))
    return g.guard(length)


def walk(name, guard, fwd, side=0.0, length=0.9):
    """A gliding fencing step that loops in place: the feet travel under a figure that stays put."""
    c = Clip(name, guard)
    c.loop = True
    lead, trail = ("l", "r") if fwd > 0 or side > 0 else ("r", "l")
    for foot, (lift, land) in ((lead, (0.0, 0.4)), (trail, (0.5, 0.9))):
        x, f, yaw, _, _ = c.g[foot]
        n = 18
        c.keys[foot] = []
        for i in range(n + 1):
            u = i / n
            # On the floor the foot slides back at a steady pace; in the air it catches up.
            if lift <= u <= land:
                s = (u - lift) / (land - lift)
                d, z = -0.5 + (3 * s * s - 2 * s**3), 0.05 * math.sin(math.pi * s)
            else:
                d, z = 0.5 - ((u - land) % 1.0) / (1 - (land - lift)), 0.0
            c.keys[foot].append((u * length, (x + side * d, f + fwd * d, yaw, 0.0, z)))
    p = c.g["hips"]
    c.at(length * 0.25, hips=(0, 0, p[2] - 0.02, p[3])).at(length * 0.5, hips=p).at(length * 0.75, hips=(0, 0, p[2] - 0.015, p[3]))
    return c.at(length, hips=p)


def parry(c, t, hilt, blade, chest=None, hips=None):
    """Meet a blow at t: there just before it, knocked back by it, then steady."""
    more = {k: v for k, v in (("chest", chest), ("hips", hips)) if v}
    c.at(t, hilt=hilt, blade=blade, **more)
    return c.at(t + 0.07, hilt=add(hilt, (0, -0.05, -0.02)), blade=(blade[0] * 1.04, blade[1] - 5)).at(t + 0.20, hilt=hilt, blade=blade)


def meet(attacker, t, reach, blade, along, hips, apart=None):
    """Hilt for a blade at angle `blade` to cross the attacker's `reach` metres up his, `along` metres up its own."""
    p, d = attacker.weapon(t)
    x = add(p, d, reach)
    side, fwd, up = -x[0], (apart or DUEL) + x[1], x[2]  # the same point, seen from across
    yaw, pitch = (math.radians(v) for v in blade)
    b = (math.sin(yaw) * math.cos(pitch), math.cos(yaw) * math.cos(pitch), math.sin(pitch))
    h = add((side, fwd, up), b, -along)
    return (h[0] - hips[0], h[1] - hips[1], h[2] - hips[2] + GUARDS["Longsword"]["hips"][2])


def build():
    # Longsword, both hands
    idle("Longsword_Idle", "Longsword")
    walk("Longsword_Advance", "Longsword", 0.34)
    walk("Longsword_Retreat", "Longsword", -0.34)
    walk("Longsword_Circle_Left", "Longsword", 0, 0.30)
    walk("Longsword_Circle_Right", "Longsword", 0, -0.30)
    single("Longsword_Cut_Down", "Longsword", "down", 1.35)
    single("Longsword_Cut_Right", "Longsword", "right", 1.35)
    single("Longsword_Cut_Left", "Longsword", "left", 1.30, step=None)
    single("Longsword_Cut_Level", "Longsword", "level", 1.40)
    single("Longsword_Cut_Rising", "Longsword", "rising", 1.30)
    single("Longsword_Thrust", "Longsword", "thrust", 1.15, step=0.44)
    high = dict(hilt=(-0.10, 0.08, 1.56), blade=(-10, 118), hips=(0, 0, -0.05, -22), chest=(-20, 0, 0))
    GUARDS["High"] = {**GUARDS["Longsword"], **high}
    low = dict(hilt=(-0.06, 0.34, 0.94), blade=(6, -32), hips=(0, 0, -0.09, -20), chest=(-10, 14, 0))
    GUARDS["Low"] = {**GUARDS["Longsword"], **low}
    idle("Longsword_High_Idle", "High", 0.7)
    idle("Longsword_Low_Idle", "Low", 0.7)

    combo = Clip("Longsword_Combo", "Longsword")
    combo.play(0, merge(blow("right"), step_r(0.18, 0.49, 0.34))).hold(0.84, "l", "r")
    combo.play(0.60, [(t, d) for t, d in blow("left") if t > 0.2]).hold(1.45, "l", "r")
    combo.play(1.22, [(t, d) for t, d in blow("down", 1.1) if t > 0.2])
    combo.at(1.50, l=(0.10, 0.30, 8, 14, 0.06)).at(1.76, l=(0.10, 0.36, 8, 0, 0)).hold(2.12, "l", "r")
    combo.at(2.35, r=(-0.13, 0.04, -30, 14, 0.07), l=(0.10, 0.36, 8, 0, 0)).guard(2.70)

    heavy = Clip("Longsword_Heavy", "Longsword")
    wind = dict(hilt=(-0.08, 0.02, 1.62), blade=(-6, 150), hips=(0, -0.07, -0.02, -32), chest=(-30, -12, 0), look=(0, 6))
    heavy.at(0.42, **wind).at(0.72, **{**wind, "hilt": (-0.08, 0.00, 1.64), "blade": (-6, 156)})
    heavy.play(0.44, merge([(t, d) for t, d in blow("down") if t > 0.35], step_r(0.24, 0.50, 0.48)))
    heavy.at(1.40, hilt=(0, 0.38, 0.82), blade=(0, -31), hips=(0, 0.24, -0.24, 20), chest=(12, 34, 0)).hold(1.50, "l", "r")
    heavy.at(1.78, r=(-0.13, 0.06, -30, 14, 0.07)).guard(2.15)

    leap = Clip("Longsword_Leap", "Longsword")
    leap.at(0.26, hilt=(-0.05, 0.10, 1.40), blade=(0, 110), hips=(0, 0.02, -0.26, -16), chest=(-10, 24, 0))
    leap.at(0.30, l=(0.10, 0.20, 8, 20, 0), r=(-0.13, -0.24, -36, 24, 0))
    leap.at(0.50, hilt=(-0.04, 0.10, 1.66), blade=(0, 132), hips=(0, 0.12, 0.20, -8), chest=(-6, -10, 0),
            l=(0.11, 0.10, 6, 40, 0.30), r=(-0.12, 0.00, -20, 45, 0.34))
    leap.at(0.70, hilt=(-0.02, 0.44, 1.44), blade=(0, 56), hips=(0, 0.28, 0.06, 4), chest=(4, 12, 0),
            l=(0.12, 0.34, 6, 10, 0.12), r=(-0.12, 0.20, -20, 20, 0.14))
    leap.at(0.80, hilt=(0, 0.48, 1.06), blade=(0, -6), hips=(0, 0.32, -0.24, 8), chest=(6, 26, 0), l=(0.13, 0.46, 6, 0, 0), r=(-0.13, 0.16, -24, 10, 0))
    leap.at(0.92, hilt=(0, 0.42, 0.88), blade=(0, -30), hips=(0, 0.33, -0.32, 8), chest=(6, 34, 0)).hold(1.12)
    leap.at(1.36, l=(0.11, 0.34, 8, 14, 0.06)).at(1.40, r=(-0.13, 0.12, -24, 10, 0)).at(1.62, r=(-0.13, -0.05, -34, 14, 0.06)).guard(1.90)

    for name, hilt, blade, chest in (("Right", (-0.24, 0.34, 1.10), (14, 74), (-26, 6, 0)), ("Left", (0.16, 0.34, 1.10), (-14, 74), (14, 6, 0)),
                                     ("High", (-0.14, 0.30, 1.54), (66, 16), (-26, -2, 0)), ("Low", (-0.12, 0.38, 1.02), (24, -48), (-14, 16, 0))):
        p = Clip(f"Longsword_Parry_{name}", "Longsword")
        parry(p, 0.20, hilt, blade, chest, (0, -0.05, -0.12, -18)).guard(0.80)
    rip = Clip("Longsword_Riposte", "Longsword")
    parry(rip, 0.20, (0.16, 0.34, 1.10), (-14, 74), (14, 6, 0), (0, -0.05, -0.12, -14))
    rip.play(0.32, merge(blow("thrust"), step_r(0.20, 0.44, 0.44))).hold(0.96, "l", "r").at(1.20, r=(-0.13, 0.06, -30, 14, 0.07)).guard(1.50)
    reel = Clip("Longsword_Stagger", "Longsword")
    reel.at(0.10, hilt=(-0.10, 0.24, 1.10), blade=(-30, 60), hips=(0, -0.10, -0.06, -10), chest=(12, -16, 8), look=(18, 14))
    reel.at(0.16, l=(0.10, 0.20, 8, 0, 0)).at(0.28, hilt=(-0.30, 0.16, 0.96), blade=(-60, 20), hips=(0, -0.24, -0.13, -20), chest=(-16, 18, -6), look=(-6, -14), l=(0.11, 0.06, 8, 14, 0.07))
    reel.at(0.42, l=(0.12, -0.02, 10, 0, 0)).at(0.60, hilt=(-0.27, 0.20, 0.94), blade=(-44, 6), hips=(0, -0.22, -0.18, -22), chest=(-14, 26, -4), look=(0, -16))
    reel.hold(0.86, "l").at(1.02, l=(0.10, 0.10, 8, 14, 0.05)).guard(1.30)
    kneel = Clip("Longsword_Yield", "Longsword")
    kneel.at(0.14, hilt=(-0.10, 0.22, 1.06), blade=(-24, 40), hips=(0, -0.10, -0.10, -8), chest=(8, -12, 6), look=(10, 12))
    kneel.at(0.45, hips=(0, -0.10, -0.30, -6), chest=(0, 18, 0), look=(0, -10), hilt=(-0.12, 0.34, 0.90), blade=(-10, -10))
    kneel.at(0.80, hips=(0, -0.06, -0.43, 0), chest=(0, 22, 0), look=(0, -18), hilt=(-0.05, 0.40, 1.43), blade=(4, -78),
             l=(0.13, -0.48, 0, 72, 0), r=(-0.13, -0.50, 0, 72, 0))
    kneel.at(1.30, hips=(0, -0.10, -0.46, 0), chest=(0, 34, 0), look=(0, -30), hilt=(-0.05, 0.40, 1.47), blade=(4, -80)).hold(1.6)

    # Greatsword: slower, wider, from the shoulder
    wide = dict(hilt=(0, 0, 0), hips=(0, 0, -0.03, 0))
    idle("Greatsword_Idle", "Greatsword", 1.0, 2.8)
    walk("Greatsword_Advance", "Greatsword", 0.36, 0, 1.1)
    single("Greatsword_Cleave", "Greatsword", "right", 2.05, 0.46, 1.45, **wide)
    single("Greatsword_Slam", "Greatsword", "down", 2.15, 0.46, 1.5, **wide)
    single("Greatsword_Sweep", "Greatsword", "level", 2.10, 0.46, 1.45, **wide)
    gc = Clip("Greatsword_Combo", "Greatsword")
    gc.play(0, merge(blow("level", 1.35, **wide), step_r(0.30, 0.69, 0.40))).hold(1.30, "l", "r")
    gc.play(0.95, [(t, d) for t, d in blow("left", 1.35, **wide) if t > 0.3]).hold(2.15, "l", "r")
    gc.play(1.85, [(t, d) for t, d in blow("down", 1.45, **wide) if t > 0.3])
    gc.at(2.34, l=(0.12, 0.34, 8, 14, 0.06)).at(2.58, l=(0.12, 0.42, 8, 0, 0)).hold(3.10, "l", "r").at(3.36, r=(-0.15, 0.04, -36, 14, 0.07), l=(0.12, 0.42, 8, 0, 0)).guard(3.80)
    parry(Clip("Greatsword_Block", "Greatsword"), 0.30, (-0.14, 0.28, 1.36), (52, 30), (-30, 4, 0), (0, -0.04, -0.14, -18)).guard(1.10)

    # Spear: the right hand drives, and the shaft slides through the left one ahead of it
    idle("Spear_Idle", "Spear")
    walk("Spear_Advance", "Spear", 0.32)
    walk("Spear_Retreat", "Spear", -0.32)
    sg = GUARDS["Spear"]

    def jab(c, t, up, pitch, lunge=0.16):
        c.at(t + 0.18, hilt=(-0.24, -0.14, 1.04), blade=(5, pitch + 3), hips=(0, -0.08, -0.11, -40), chest=(-46, 6, 0), gap=(-0.56,))
        c.at(t + 0.32, hilt=(-0.13, 0.24, 1.10 + up), blade=(3, pitch), hips=(0, lunge, -0.17, -14), chest=(-6, 18, 0), gap=(-0.20,), l=(0.09, 0.27 + lunge * 1.2, 4, 0, 0))
        return c.at(t + 0.42, hilt=(-0.13, 0.25, 1.10 + up), blade=(3, pitch), hips=(0, lunge, -0.17, -14), chest=(-5, 18, 0), gap=(-0.20,))

    jab(Clip("Spear_Thrust", "Spear"), 0, 0, 5).guard(0.95)
    jab(Clip("Spear_Thrust_High", "Spear"), 0, 0.14, 14).guard(0.95)
    jab(Clip("Spear_Thrust_Low", "Spear"), 0, -0.04, -18).guard(0.95)
    sc = Clip("Spear_Combo", "Spear")
    jab(jab(jab(sc, 0, 0, 5, 0.08), 0.36, 0.14, 14, 0.12), 0.74, 0, 2, 0.24).guard(1.75)
    sw = Clip("Spear_Sweep", "Spear")
    sw.at(0.34, hilt=(-0.14, -0.04, 1.06), blade=(-62, 10), hips=(0, -0.05, -0.11, -44), chest=(-62, 4, 0))
    sw.at(0.50, hilt=(-0.16, 0.12, 1.06), blade=(-10, -2), hips=(0, 0.06, -0.15, -18), chest=(-20, 12, 0), gap=(-0.36,))
    sw.at(0.64, hilt=(-0.10, 0.16, 1.06), blade=(48, -8), hips=(0, 0.08, -0.16, 2), chest=(22, 14, 0)).at(0.84, hilt=(-0.08, 0.14, 1.05), blade=(62, -10), chest=(30, 14, 0), gap=(-0.34,)).guard(1.35)
    parry(Clip("Spear_Block", "Spear"), 0.20, (-0.24, 0.32, 1.30), (78, 12), (-16, 4, 0), (0, -0.04, -0.13, -20)).guard(0.85)

    # One-handed sword, the left arm free for balance
    idle("Sword_Idle", "Sword")
    left = (0.30, 0.04, 1.16)

    def light(c, t, kind):
        """A short cut from the elbow and shoulder; it lands 0.24 s after t."""
        p = {"a": ((-0.32, 0.12, 1.42), (-120, 60), (-0.12, 0.50, 1.22), (-4, 14), (0.10, 0.40, 1.06), (62, -10), -26, 14, 26),
             "b": ((0.10, 0.22, 1.36), (125, 55), (-0.14, 0.51, 1.22), (4, 12), (-0.36, 0.34, 1.08), (-60, -8), 22, 0, -22),
             "c": ((-0.26, 0.16, 1.62), (0, 118), (-0.16, 0.52, 1.24), (0, 14), (-0.16, 0.44, 1.02), (0, -22), -14, 14, 16)}[kind]
        c.at(t + 0.14, hilt=p[0], blade=p[1], chest=(p[6], 2, 0), hips=(0, 0.0, -0.07, p[6] / 2), off=(0.22, 0.24, 1.14))
        c.at(t + 0.24, hilt=p[2], blade=p[3], chest=(p[7], 14, 0), hips=(0, 0.13, -0.12, p[7] / 2), off=left, l=(0.10, 0.30, 8, 0, 0))
        return c.at(t + 0.33, hilt=p[4], blade=p[5], chest=(p[8], 16, 0), hips=(0, 0.14, -0.12, p[8] / 2), off=add(left, (0.02, -0.06, -0.02)))

    for k in "abc":
        light(Clip(f"Sword_Light_{k.upper()}", "Sword"), 0, k).guard(0.85)
    lc = Clip("Sword_Light_Combo", "Sword")
    light(light(light(lc, 0, "a"), 0.34, "b"), 0.70, "c").hold(1.16).guard(1.60)

    def one_hand(name, kind, end, scale=1.0, step=0.42):
        c = Clip(name, "Sword")
        ph = [(t, {**d, "off": (0.30, 0.10 - 0.16 * (i > 1), 1.18 - 0.06 * (i > 1))}) for i, (t, d) in enumerate(blow(kind, scale, hilt=(-0.10, 0.0, 0.0)))]
        hit = HIT[kind] * scale
        c.play(0, merge(ph, step_r(hit * 0.35, hit * 0.98, step))).hold(c.length + 0.04, "l", "r")
        return c.at(c.length + (end - c.length) * 0.5, r=(-0.13, 0.06, -30, 14, 0.07)).guard(end)

    one_hand("Sword_Heavy_A", "right", 1.50, 1.15)
    one_hand("Sword_Heavy_B", "down", 1.60, 1.2)
    one_hand("Sword_Uppercut", "rising", 1.30)
    one_hand("Sword_Thrust", "thrust", 1.10, step=0.46)
    par = Clip("Sword_Parry", "Sword")
    parry(par, 0.18, (-0.12, 0.40, 1.12), (30, 70), (4, 6, 0), (0, -0.04, -0.10, -10)).guard(0.70)

    # Sword and shield
    idle("Shield_Idle", "Shield")
    bl = Clip("Shield_Block", "Shield")
    bl.at(0.16, off=(0.03, 0.36, 1.53), hips=(0, 0.02, -0.17, -26), chest=(-22, 18, 0), hilt=(-0.30, 0.14, 1.00))
    bl.at(0.24, off=(0.04, 0.28, 1.50), hips=(0, -0.07, -0.18, -26), chest=(-22, 12, 0)).at(0.42, off=(0.03, 0.35, 1.53), hips=(0, -0.03, -0.17, -26), chest=(-22, 17, 0)).guard(0.90)
    ba = Clip("Shield_Bash", "Shield")
    ba.at(0.22, off=(0.12, 0.24, 1.36), hips=(0, -0.08, -0.16, -36), chest=(-34, 14, 0), hilt=(-0.30, 0.14, 1.02))
    ba.at(0.36, off=(0.04, 0.54, 1.50), hips=(0, 0.20, -0.14, -8), chest=(-2, 20, 0), l=(0.10, 0.40, 8, 0, 0)).hold(0.50).guard(0.95)
    bs = Clip("Shield_Block_Cut", "Shield")
    bs.at(0.16, off=(0.03, 0.36, 1.53), hips=(0, 0.02, -0.17, -26), chest=(-22, 18, 0), hilt=(-0.30, 0.14, 1.06)).at(0.24, off=(0.04, 0.28, 1.50))
    bs.play(0.18, merge([(t, {**d, "off": (0.28, 0.12, 1.14)}) for t, d in blow("right", hilt=(-0.10, 0, 0))], step_r(0.18, 0.49, 0.38))).hold(1.0, "l", "r")
    bs.at(1.22, r=(-0.13, 0.06, -30, 14, 0.07)).guard(1.50)

    duels()
    bout()


def duels():
    """Pairs for two figures DUEL metres apart, facing each other: play _A and _B from the same moment."""
    def pair(name, moves, end, finish=None):
        """moves: (who strikes, when, blow, the other's blade angle, metres up each blade, his chest yaw)."""
        a, b = Clip(f"Duel_{name}_A", "Longsword"), Clip(f"Duel_{name}_B", "Longsword")
        for i, (who, t0, kind, blade, reach, along, chest) in enumerate(moves):
            hitter, other = (a, b) if who == "A" else (b, a)
            t = round(t0 + HIT[kind], 4)
            # The parry stops the blade, so the blow ends there and bounces.
            ph = [p for p in blow(kind) if (p[0] > 0.2 or not i) and p[0] <= HIT[kind]]
            hitter.play(t0, ph)
            for f in "lr":
                hitter.hold(round(t0 + 0.18, 4), f)
            hitter.at(t, l=(0.10, 0.30, 8, 0, 0))
            hilt_at, blade_at = (hitter.keys[c][-1][1] for c in ("hilt", "blade"))
            swing = dict(down=0, right=-1, left=1)[kind]
            hips = (0, 0.02, -0.12, -14 if chest < 0 else -8)
            hitter.exact.append(t)
            other.exact.append(t)
            other.hold(round(t - 0.27, 4), "hilt", "blade", "hips", "chest")
            hilt = meet(hitter, t, reach, blade, along, hips)
            parry(other, t, hilt, blade, (chest, 6, 0), hips)
            bounce = dict(hilt=add(hilt_at, (0.02 * swing, -0.07, 0.04)), blade=(blade_at[0] + 16 * swing, blade_at[1] + 15 - 6 * abs(swing)))
            hitter.at(round(t + 0.10, 4), **bounce)
            CONTACTS.append((hitter, other, t, DUEL))
            for c in (a, b):
                c.length = max(c.length, t)
        if finish:
            finish(a, b)
        a.guard(end) if a.length < end else None
        if not finish:
            b.guard(end)
        return a, b

    pair("High", [("A", 0, "down", (62, 22), 0.70, 0.20, -30)], 1.40)
    pair("Right", [("A", 0, "right", (50, 66), 0.76, 0.32, 12)], 1.40)
    pair("Left", [("A", 0, "left", (-60, 62), 0.76, 0.34, -36)], 1.40)
    pair("Exchange", [("A", 0.0, "right", (50, 66), 0.76, 0.32, 12), ("B", 0.62, "right", (50, 66), 0.76, 0.32, 12),
                      ("A", 1.34, "left", (-60, 62), 0.76, 0.34, -36), ("B", 2.02, "down", (62, 22), 0.70, 0.20, -30),
                      ("A", 2.76, "down", (62, 22), 0.70, 0.20, -30)], 4.10)

    def end_it(a, b):
        t, lunge = 1.10, dict(hilt=(-0.10, 0.46, 1.22), blade=(4, 0), hips=(0, 0.22, -0.17, 10), chest=(18, 16, 0))
        a.at(t, hilt=(-0.20, 0.10, 1.12), blade=(5, 6), hips=(0, -0.02, -0.10, -36), chest=(-40, 6, 0)).hold(t, "l", "r")
        a.at(t + 0.09, r=(-0.12, 0.10, -20, 18, 0.09)).at(t + 0.18, r=(-0.12, 0.42, -20, 0, 0), **lunge).at(t + 0.26, **lunge)
        a.at(t + 0.46, hilt=(-0.18, 0.18, 1.10), blade=(4, 14), hips=(0, 0.14, -0.13, -10), chest=(-14, 8, 0)).hold(t + 0.60, "l", "r")
        a.at(t + 0.84, r=(-0.13, 0.06, -30, 14, 0.07))
        k = CLIPS["Longsword_Yield"]
        for c, keys in k.keys.items():
            if c in ("l", "r"):
                b.hold(t + 0.50, c)
            elif b.keys[c][-1][0] < t + 0.12:
                b.hold(t + 0.12, c)
            for kt, v in keys[1:]:
                if t + 0.14 + kt > b.keys[c][-1][0] + 1e-6:
                    b.at(round(t + 0.14 + kt, 4), **{c: v})
        b.length = 2.9

    pair("Finish", [("A", 0, "right", (50, 66), 0.76, 0.32, 12)], 2.9, end_it)


class Bout(Clip):
    """One side of a long fight that covers ground: its keys are relative to a body that moves, and its feet stay where they step."""

    FOOT = dict(lead=(0.10, 0.18, 8), trail=(0.13, -0.20, 42))  # out to its own side, ahead, turned out
    RATE = 120

    def ground(self, length, root, passes, kneel=None):
        """root(t) = side, forward, yaw. passes: (start, end, foot) of steps that bring the back foot forward or the front one back."""
        self.root, self.length = root, length
        role = {"l": "lead", "r": "trail"}
        self.steps = {"l": [], "r": []}  # start, end, from, to, lift
        busy = sorted(passes)
        down = {f: (*self.home(f, role[f], 0.0), 0.0) for f in "lr"}
        t, end = 0.0, self.length

        def go(f, t0, t1, spot, lift):
            self.steps[f].append((t0, t1, down[f], spot, lift))
            down[f] = spot
        while t < end:
            if busy and busy[0][0] <= t:
                t0, t1, f = busy.pop(0)
                role[f], role["lr".replace(f, "")] = ("trail", "lead") if role[f] == "lead" else ("lead", "trail")
                go(f, t0, t1, (*self.home(f, role[f], t1 + 0.06), 0.0), 0.085)
                t = t1
                continue
            if kneel and t >= kneel:
                go("r", t, t + 0.42, (*self.place((-0.13, -0.50, 0), t + 0.6), 72.0), 0.05)
                go("l", t + 0.24, t + 0.66, (*self.place((0.13, -0.48, 0), t + 0.6), 72.0), 0.04)
                break
            # Otherwise a foot follows once the body has left it behind.
            took = 0.30
            if t + took < min([busy[0][0] if busy else 99, kneel or 99]) + 0.02:
                def off(f):
                    h, d = self.home(f, role[f], t + took + 0.08), down[f]
                    return math.hypot(h[0] - d[0], h[1] - d[1]) + abs(h[2] - d[2]) / 220
                f = max("lr", key=off)
                if off(f) > 0.075:
                    go(f, t, t + took, (*self.home(f, role[f], t + took + 0.10), 0.0), 0.03 + 0.08 * min(0.5, off(f)))
                    t += took + 0.03
                    continue
            t += 1 / 60

    def place(self, spot, t):
        (x, f, yaw), (rx, rf, ryaw) = spot, self.root(t)
        s, c = math.sin(math.radians(ryaw)), math.cos(math.radians(ryaw))
        return rx + x * c + f * s, rf - x * s + f * c, ryaw + yaw

    def home(self, foot, role, t):
        side = 1 if foot == "l" else -1
        x, f, yaw = self.FOOT[role]
        return self.place((side * x, f, side * yaw), t)

    def foot(self, f, t):
        """Where a foot is on the ground of the clip: side, forward, yaw, heel, lift."""
        here = self.steps[f][0][2] if self.steps[f] else (*self.home(f, "lead" if f == "l" else "trail", 0.0), 0.0)
        for t0, t1, a, b, lift in self.steps[f]:
            if t >= t1:
                here = b
            elif t > t0:
                u = (t - t0) / (t1 - t0)
                s = u * u * u * (u * (6 * u - 15) + 10)
                p = tuple(x + (y - x) * s for x, y in zip(a, b))
                return (*p[:3], p[3] + 26 * math.sin(math.pi * min(1.0, u * 1.25)) ** 2 * (lift / 0.085), lift * math.sin(math.pi * u) ** 1.6)
            else:
                break
        return (*here, 0.0)

    def value(self, c, t):
        if c in ("l", "r"):
            x, f, yaw, heel, lift = self.foot(c, t)
            rx, rf, ryaw = self.root(t)
            s, k = math.sin(math.radians(ryaw)), math.cos(math.radians(ryaw))
            x, f = (x - rx) * k - (f - rf) * s, (x - rx) * s + (f - rf) * k
            # The heel of a foot left behind comes up by itself.
            return x, f, yaw - ryaw, heel + max(0.0, -0.24 - f) * 110 * (heel < 40), lift
        v = super().value(c, t)
        if c == "hips":  # the weight goes over the standing foot
            up = {f: self.foot(f, t)[4] / 0.085 for f in "lr"}
            u = min(1.0, min(abs(t - e) for e in self.exact) / 0.13)
            v = (v[0] + 0.022 * u * (up["r"] - up["l"]), v[1], v[2] - 0.012 * u * (up["r"] + up["l"]), v[3])
        return v

    def placed(self, t, solved):
        R, offset, *rest = solved
        x, f, yaw = self.root(t)
        T, h = facing(yaw), (0, 0, 0.95)
        return ({b: mul(T, m) for b, m in R.items()}, sub(add(turn(T, add(offset, h)), world((x, f, 0))), h), *rest)


BOUT = 1.70  # metres between the bodies when blades meet: each leans in on top of that


def bout():
    """A long duel in one piece: circling, an exchange, a bind, a dodge and a finish. Starts DUEL apart like the short ones."""
    a, b = Clip.__new__(Bout), Clip.__new__(Bout)
    for c, n in ((a, "A"), (b, "B")):
        Clip.__init__(c, f"Duel_Bout_{n}", "Longsword")
    end, sides = 14.4, {"A": (a, b), "B": (b, a)}
    # Who strikes, when it lands, how. Every blow passes a foot forward and drives the other back a step.
    blows = [("A", 1.55, "right"), ("A", 2.13, "left"), ("B", 2.72, "right"), ("B", 3.26, "left"), ("A", 3.86, "down"), ("B", 4.42, "left"), ("B", 5.00, "down"),
             ("A", 6.72, "left"), ("B", 7.28, "right"), ("A", 7.84, "left"), ("A", 8.46, "level"), ("B", 9.04, "left"),
             ("A", 9.62, "right"), ("A", 10.16, "left"), ("B", 10.74, "right"), ("A", 11.28, "left"), ("A", 11.86, "thrust")]
    bind, slip, last = 5.00, 8.46, 11.86
    guard = dict(right=((50, 66), 0.76, 0.32, 12, 8), left=((-60, 62), 0.76, 0.34, -36, -16), down=((62, 22), 0.70, 0.20, -30, 2))

    # The ground they cover: distance, the turn of the line between them, and how far each blow drives it.
    apart = [(0, (DUEL,)), (0.6, (1.98,)), (1.05, (1.96,)), (1.5, (BOUT,)), (bind, (BOUT,)), (bind + 0.40, (1.46,)), (bind + 0.62, (1.50,)),
             (bind + 1.10, (2.10,)), (6.25, (2.08,)), (6.68, (BOUT,)), (slip - 0.45, (BOUT,)), (slip - 0.02, (2.00,)), (slip + 0.12, (2.0,)), (slip + 0.52, (BOUT,)),
             (last - 0.3, (1.72,)), (last, (1.70,)), (last + 0.35, (1.72,)), (last + 1.4, (2.05,)), (end, (2.08,))]
    line = [(0, (0,)), (1.3, (26,)), (2.4, (34,)), (3.9, (24,)), (bind, (32,)), (bind + 0.7, (72,)), (6.4, (100,)), (7.8, (112,)), (9.0, (104,)), (10.2, (122,)), (last, (134,)), (end, (138,))]
    n = round((end + 1) * Bout.RATE)
    c, path = (0.0, DUEL / 2), []
    for i in range(n + 1):
        t = i / Bout.RATE
        push = sum((1 if w == "A" else -1) * 0.38 * 30 * u * u * (1 - u) ** 2 / 0.40 for w, hit, _ in blows for u in [(t - hit + 0.36) / 0.40] if 0 < u < 1)
        th = curve(line, t)[0]
        c = (c[0] + math.sin(math.radians(th)) * push / Bout.RATE, c[1] + math.cos(math.radians(th)) * push / Bout.RATE)
        path.append((*c, th, curve(apart, t)[0]))
    path = smooth(path, 0.07 * Bout.RATE)
    path[:12] = [tuple(p + (q - p) * (i / 12) ** 2 for p, q in zip((0.0, DUEL / 2, 0.0, DUEL), path[12])) for i in range(12)]

    def at(t):
        x = max(0.0, min(n - 1.001, t * Bout.RATE))
        i = int(x)
        return tuple(p + (q - p) * (x - i) for p, q in zip(path[i], path[i + 1]))

    def root(sign):
        def where(t):
            x, f, th, d = at(t)
            x, f = x - sign * math.sin(math.radians(th)) * d / 2, f - sign * math.cos(math.radians(th)) * d / 2
            return (x, f, th) if sign > 0 else (-x, DUEL - f, th)
        return where

    passes = {"A": [], "B": []}
    trail = {"A": "r", "B": "r"}
    flip = dict(l="r", r="l")
    for who, t, kind in blows:
        them = "B" if who == "A" else "A"
        want = {"right": "r", "down": "r", "level": "r", "thrust": "r", "left": "l"}[kind]
        assert trail[who] == want, (who, t, kind)
        passes[who].append((t - 0.36, t + 0.03, trail[who]))
        trail[who] = flip[trail[who]]
        if kind != "thrust":
            passes[them].append((t - 0.32, t + 0.07, flip[trail[them]]))
            trail[them] = flip[trail[them]]
    a.ground(end, root(1), passes["A"])
    b.ground(end, root(-1), passes["B"], last + 0.28)

    G = GUARDS["Longsword"]
    # They feel each other out: small changes of guard while they circle.
    for f, ks in ((a, ((0.38, (-0.04, 0.29, 1.09), (-7, 52), -14, -8), (0.85, (0.02, 0.38, 1.05), (6, 34), -18, -8))),
                  (b, ((0.48, (-0.04, 0.30, 1.01), (8, 36), -18, -14), (0.98, (0.02, 0.31, 1.09), (-8, 52), -14, -6)))):
        for t, h, bl, hy, cy in ks:
            f.at(t, hilt=h, blade=bl, hips=(0, 0, -0.08, hy), chest=(cy, 7, 0))

    def rest(c, t, k):
        """Between two actions: gather the blade, or stand on guard when there is time."""
        prev = c.keys["hilt"][-1][0]
        gap = t - prev
        if gap > 0.85:
            for j in range(1, max(2, round(gap / 0.75))):
                u = prev + gap * j / max(2, round(gap / 0.75))
                w = math.sin(j * 2.1 + k)
                c.at(round(u, 4), hilt=add(G["hilt"], (0.03 * w, -0.02, 0.04 + 0.03 * w)), blade=(8 * w, 48 + 8 * w), hips=(0, 0, -0.08, -14 + 5 * w), chest=(-10 + 7 * w, 7, 0))

    for k, (who, t, kind) in enumerate(blows):
        hitter, other = sides[who]
        ph = [(round(t - HIT[kind] + dt, 4), d) for dt, d in blow(kind)]
        up = ph[0][0]
        rest(hitter, up, k)
        prev, was = hitter.keys["hilt"][-1][0], hitter.keys["blade"][-1][1]
        if up - prev > 0.22:  # over the top into the next blow, not back the way it came
            q = ph[0][1]
            hitter.at(round(prev + (up - prev) * 0.5, 4), hilt=(q["hilt"][0] * 0.45, 0.25, 1.30), blade=((was[0] + q["blade"][0]) / 2, 60 if kind == "level" else 72))
        for dt, d in ph:
            if kind not in ("level", "thrust") and dt > t:
                break
            d = {c: (v if c != "hips" else (v[0], v[1] * 0.45, v[2], v[3])) for c, v in d.items() if c != "look"}
            if kind == "level":
                d["blade"] = (d["blade"][0], d["blade"][1] + 9)
            if kind == "thrust" and dt >= t:
                d["hilt"] = (-0.06, 0.45, 1.24)
            hitter.at(dt, **d)
        if kind in guard:
            blade, reach, along, chest, hy = guard[kind]
            dist = at(t)[3]
            for c in (hitter, other):
                c.exact.append(t)
            hips = (0, -0.01, -0.12, hy)
            rest(other, t - 0.16, k + 3)
            hilt = meet(hitter, t, reach, blade, along, hips, dist)
            CONTACTS.append((hitter, other, t, dist))
            swing = dict(down=0, right=-1, left=1)[kind]
            hx, bx = (hitter.keys[c][-1][1] for c in ("hilt", "blade"))
            if t != bind:
                hitter.at(round(t + 0.11, 4), hilt=add(hx, (0.02 * swing, -0.07, 0.04)), blade=(bx[0] + 16 * swing, bx[1] + 15 - 6 * abs(swing)))
                other.at(t, hilt=hilt, blade=blade, hips=hips, chest=(chest, 6, 0))
                other.at(round(t + 0.08, 4), hilt=add(hilt, (0.01 * swing, -0.05, -0.02)), blade=(blade[0] * 1.05, blade[1] - 6), hips=(0, -0.045, -0.135, hy), chest=(chest * 1.05, 3, 0))
                continue
            # Blade on blade: they press, turning about each other, until A throws B off.
            for dt, dx, df, dz, dy, dp in ((0.18, 0.03, -0.06, 0.02, 7, 10), (0.38, -0.02, -0.12, 0.05, -3, 20), (0.56, 0.02, -0.15, 0.03, 4, 24)):
                hitter.at(round(t + dt, 4), hilt=add(hx, (dx, df, dz)), blade=(bx[0] + dy, bx[1] + dp), hips=(0, 0.10, -0.15, 12), chest=(8, 17, 0))
            hitter.at(round(t + 0.78, 4), hilt=(-0.12, 0.22, 1.24), blade=(-26, 72), hips=(0, -0.10, -0.12, -6), chest=(6, -8, 5), look=(6, 6))
            hitter.at(round(t + 1.08, 4), hilt=(-0.10, 0.27, 1.06), blade=(-16, 44), hips=(0, -0.03, -0.12, -12), chest=(-8, 10, 0), look=(0, 0))
            for i in range(0, 17, 2):
                u = i / 16
                tt = round(t + 0.56 * u, 4)
                hp = (0, -0.01 + 0.08 * u, -0.12 - 0.03 * u, hy)
                bl = (blade[0] + 4 * math.sin(3 * u), blade[1] + 16 * u)
                other.at(tt, hilt=meet(hitter, tt, reach - 0.12 * u, bl, along, hp, at(tt)[3]), blade=bl)
                CONTACTS.append((hitter, other, tt, at(tt)[3]))
            other.at(t, hips=hips, chest=(chest, 6, 0)).at(round(t + 0.56, 4), hips=(0, 0.07, -0.15, hy), chest=(chest + 8, 14, 0))
            other.at(round(t + 0.72, 4), hilt=(-0.02, 0.50, 1.34), blade=(40, 48), hips=(0, 0.13, -0.10, 10), chest=(6, 16, 0))
            other.at(round(t + 1.06, 4), hilt=(-0.03, 0.32, 1.10), blade=(6, 48), hips=(0, 0, -0.08, -14), chest=(-10, 8, 0))
        elif kind == "level":
            # Under it, and back up into a blow of their own.
            rest(other, t - 0.34, k)
            other.at(round(t - 0.24, 4), hilt=(0.02, 0.30, 1.02), blade=(20, 46), hips=(0, -0.03, -0.14, -4), chest=(0, 14, 0))
            other.at(round(t + 0.02, 4), hilt=(0.08, 0.30, 1.02), blade=(46, 34), hips=(0.03, -0.14, -0.33, 4), chest=(14, 38, -4), look=(0, 14))
            other.at(round(t + 0.14, 4), hilt=(0.10, 0.28, 1.06), blade=(64, 40), hips=(0.02, -0.12, -0.31, 8), chest=(18, 34, -4), look=(0, 14))
            other.at(round(t + 0.36, 4), look=(0, 0))

    # After the thrust: A draws back and lets the point sink, B goes down on their knees and leans on the sword.
    a.at(last + 0.30, hilt=(-0.06, 0.43, 1.22), blade=(1, 2), hips=(0, 0.10, -0.16, 10), chest=(16, 16, 0))
    a.at(last + 0.75, hilt=(-0.20, 0.16, 1.10), blade=(6, 12), hips=(0, 0.0, -0.10, -4), chest=(-10, 6, 0))
    a.at(last + 1.35, hilt=(-0.12, 0.28, 1.00), blade=(10, -8), hips=(0, 0, -0.05, -8), chest=(-6, 4, 0))
    a.at(last + 2.1, hilt=(-0.14, 0.27, 0.93), blade=(14, -34), hips=(0, 0, -0.03, -8), chest=(-4, 4, 0), look=(0, -8)).at(end, hilt=(-0.14, 0.27, 0.92), blade=(14, -36))
    y = CLIPS["Longsword_Yield"]
    for ch, keys in y.keys.items():
        for kt, v in keys[1:]:
            tt = round(last - 0.02 + kt * 1.15, 4)
            if ch not in ("l", "r") and tt > b.keys[ch][-1][0]:
                b.at(tt, **{ch: v})
    b.length = a.length = end


# --- solving a frame ---

def solve(clip, t, memory, given=None):
    """World turns for every bone, and the hips' offset. `given`: how far the hips sink and which way elbows and fists point."""
    side, fwd, up, hyaw = clip.value("hips", t)
    cyaw, cpitch, croll = clip.value("chest", t)
    lyaw, lpitch = clip.value("look", t)
    R, errors = {}, []
    R["Hips"] = facing(hyaw, cpitch * 0.2, croll * 0.3)
    R["Chest"] = facing(cyaw, cpitch, croll)
    R["Spine"] = part_way(R["Hips"], R["Chest"], 0.5)
    R["Head"] = facing(cyaw * 0.15 + lyaw, cpitch * 0.25 - lpitch, croll * 0.3)
    R["Neck"] = part_way(R["Chest"], R["Head"], 0.5)

    # Legs first: the hips sink if a foot is out of reach.
    feet, drop = {}, 0.0
    for s, name, ch in ((1, "Left", "l"), (-1, "Right", "r")):
        x, f, yaw, heel, lift = clip.value(ch, t)
        flat_foot, foot = facing(yaw), facing(yaw, heel)
        ball = add(world((x, f, lift)), turn(flat_foot, sub(BALL, (0, 0, 0))))
        ankle = add(ball, turn(foot, sub(ANKLE, BALL)))
        joint = add(MID, turn(R["Hips"], sub((s * HIP[0], 0, HIP[2]), MID)))
        feet[name] = (joint, ankle, foot, flat_foot, yaw)
        d = sub(ankle, add(joint, world((side, fwd, up))))
        reach = (THIGH + SHIN) * 0.995
        far = d[0] ** 2 + d[1] ** 2
        if norm(d) > reach and far < reach**2:
            drop = max(drop, -d[2] - math.sqrt(reach**2 - far))
    if given:
        drop = given["drop"]
    memory["drop"] = drop
    shift = add(world((side, fwd, up)), (0, 0, -drop))
    for name, (joint, ankle, foot, flat_foot, yaw) in feet.items():
        joint = add(joint, shift)
        pole = add(turn(facing(yaw), (0, -1, 0.0)), turn(R["Hips"], (0, -1, 0.0)))
        a, b, n, end = limb(joint, ankle, pole, THIGH, SHIN)
        n = tuple(-v for v in n)  # knees bend the other way from elbows
        R[name + "UpperLeg"], R[name + "LowerLeg"] = frame((0, 0, -1), X, a, n), frame((0, 0, -1), X, b, n)
        R[name + "Foot"], R[name + "Toes"] = foot, flat_foot
        errors.append(norm(sub(end, ankle)))

    # The trunk carries the shoulders.
    hips0, spine0 = (0, 0, 0.95), (0, 0, 1.02)
    hips = add(add(MID, shift), turn(R["Hips"], sub(hips0, MID)))
    spine = add(hips, turn(R["Hips"], sub(spine0, hips0)))
    chest = add(spine, turn(R["Spine"], sub(CHEST, spine0)))
    grip, blade = clip.weapon(t)
    grip = add(grip, (0, 0, -drop))
    hands = {}
    for s, name in ((-1, "Right"), (1, "Left")):
        held = name == "Right" or clip.two
        if name == "Right":
            goal = grip
        elif held:
            goal = add(grip, blade, -clip.value("gap", t)[0])
        else:
            o = clip.value("off", t)
            goal = add(chest, turn(R["Chest"], sub(world(o), CHEST)))
        clav = add(chest, turn(R["Chest"], sub((s * 0.04, 0, 1.42), CHEST)))
        rest = turn(R["Chest"], (s, 0, 0))
        lean = unit(sub(goal, clav))
        out = unit(add(rest, lean, 0.28))
        axis = cross(rest, out)
        R[name + "Shoulder"] = R["Chest"] if norm(axis) < 1e-6 else mul(rot(unit(axis), math.degrees(math.asin(min(1.0, norm(axis))))), R["Chest"])
        joint = add(clav, out, 0.16)
        lifted = max(0.6 if clip.shield and not held else 0.0, min(1.0, (goal[2] + drop - 1.25) / 0.35))
        pole = add((s * 0.55, 0.15, -1.0), sub((s * 1.0, -0.35, -0.25), (s * 0.55, 0.15, -1.0)), lifted)
        pole = turn(facing(cyaw * 0.7), pole)
        elbow, fist = memory.get(name, (None, None))
        if given:
            pole, elbow, fist = given[name][0], None, None
        aim = given[name][1] if given else fist[0] if fist else (0, 0, -1)
        for _ in range(0 if given else 16):
            a, b, n, end = limb(joint, add(goal, aim, -GRIP), pole, ELBOW, WRIST, elbow)
            # The fist lies square across the grip, otherwise as straight on from the arm as it can.
            want = ease(fist, add(flat(b, blade), flat((0, 0, -1), blade), 0.30), blade, SWING * 30 / FPS) if held else b
            aim = unit(add(aim, want))
        if held:
            aim = unit(flat(aim, blade))
            a, b, n, end = limb(joint, add(goal, aim, -GRIP), pole, ELBOW, WRIST, elbow)
        else:
            a, b, n, end = limb(joint, add(goal, aim, -GRIP), pole, ELBOW, WRIST, elbow)
        d = unit(sub(end, joint))
        R[name + "UpperArm"] = frame((0, 0, -1), X, a, n)
        low = frame((0, 0, -1), X, b, n)
        R[name + "Hand"] = frame((0, 0, -1), (0, -1, 0), aim, blade) if held else low
        # The forearm shares a wrist's twist, and lets go of it past a quarter turn so it never flips.
        palm, thumb = turn(low, (0, -1, 0)), flat(turn(R[name + "Hand"], (0, -1, 0)), b)
        twist = 50 * norm(thumb) * dot(cross(palm, unit(thumb)), b) if norm(thumb) > 1e-3 else 0.0
        R[name + "LowerArm"] = mul(rot(b, twist), low)
        memory[name] = ((cross(n, d), d), (aim, blade))
        if held:
            errors.append(norm(sub(add(end, aim, GRIP), goal)))
        hands[name] = add(end, aim, GRIP)
    offset = sub(hips, hips0)
    return R, offset, errors, hands, blade, feet


PARENT = {"Hips": None, "Spine": "Hips", "Chest": "Spine", "Neck": "Chest", "Head": "Neck"}
for _s in ("Left", "Right"):
    PARENT.update({_s + "Shoulder": "Chest", _s + "UpperArm": _s + "Shoulder", _s + "LowerArm": _s + "UpperArm", _s + "Hand": _s + "LowerArm",
                   _s + "UpperLeg": "Hips", _s + "LowerLeg": _s + "UpperLeg", _s + "Foot": _s + "LowerLeg", _s + "Toes": _s + "Foot"})


def frames(clip):
    n, k = max(1, round(clip.length * FPS)), max(1, round(FPS / 30))
    memory = {}
    solve(clip, 0, memory)  # settle the wrists
    solve(clip, 0, memory)
    times, rows = [min(i / FPS, clip.length) for i in range(n + 1)], []
    for t in times:
        solve(clip, t, memory)
        rows.append([v for name in ("Right", "Left") for d in (memory[name][0][0], memory[name][1][0]) for v in d] + [memory["drop"]])
    # Once more with the elbows, fists and knees going round without a jerk. The hips sink before they must.
    sink = [max(r[12] for r in rows[max(0, i - 3 * k):i + 3 * k + 1]) for i in range(n + 1)]
    raw = [(*r[:12], d) for r, d in zip(rows, sink)]
    if not clip.loop and not isinstance(clip, Bout) and all(k[-1][1] == k[0][1] for k in clip.keys.values()):
        raw = [tuple(p + (q - p) * max(0.0, 1 - (n - i) / (8 * k)) for p, q in zip(r, raw[0])) for i, r in enumerate(raw)]  # home again
    rows = smooth(raw, 1.8 * k, clip.loop)
    if not clip.loop:
        near = [min(1.0, min(i, n - i) / (6 * k)) for i in range(n + 1)]
        rows = [tuple(p + (q - p) * u for p, q in zip(a, b)) for a, b, u in zip(raw, rows, near)]
    out = []
    for i, (t, r) in enumerate(zip(times, rows)):
        given = {"Right": (r[0:3], r[3:6]), "Left": (r[6:9], r[9:12]), "drop": r[12]}
        out.append((i / FPS, clip.placed(t, solve(clip, t, {}, given))))
    return out


def keyed(clip):
    """The clip as key(...) lines. A loop ends exactly as it starts."""
    lines, prev, first = [], {}, None
    all_frames = frames(clip)
    for i, (t, (R, offset, *_)) in enumerate(all_frames):
        if clip.loop and i == len(all_frames) - 1:
            R, offset = all_frames[0][1][:2]
        parts = []
        for bone, parent in PARENT.items():
            local = R[bone] if parent is None else mul(back(R[parent]), R[bone])
            e = euler(local, prev.get(bone, (0, 0, 0)))
            prev[bone] = e
            v = e + tuple(offset) if parent is None else e
            parts.append(f'"{bone}",({",".join(f"{x:.4f}" for x in v)})')
        lines.append(f'key("{clip.name}{"_Loop" if clip.loop else ""}",{t:.4f},{",".join(parts)})')
    return lines


PROPS = {
    # Built with the grip at the origin and the blade up, then laid in the hanging right hand: point forward.
    "longsword": "[box(0.045,0.012,0.95) | move(0,0,0.60), box(0.03,0.22,0.03) | move(0,0,0.11), cyl(0.015,0.32) | move(0,0,-0.07)]",
    "greatsword": "[box(0.06,0.014,1.25) | move(0,0,0.80), box(0.035,0.34,0.035) | move(0,0,0.15), cyl(0.017,0.50) | move(0,0,-0.12)]",
    "spear": "[cyl(0.016,2.1) | move(0,0,0.45), cone(0.035,0.002,0.28) | move(0,0,1.62)]",
    "sword": "[box(0.045,0.012,0.72) | move(0,0,0.45), box(0.03,0.18,0.03) | move(0,0,0.07), cyl(0.015,0.16) | move(0,0,-0.02)]",
}


def script(names, prop=None):
    text = (ROOT / "crates/sculta-core/assets/mannequin.sculta").read_text(encoding="utf8")
    if prop:
        text += f'\nprop = {PROPS[prop]} | rot(90,0,0) | move(-0.20,0,0.815) | mat("prop", color=(0.75,0.12,0.12))\nbind("prop", "RightHand")\n'
    return text + "\n" + "\n".join(line for n in names for line in keyed(CLIPS[n])) + "\n"


def blade_gap(a, b, t, apart):
    """Shortest distance between the two blades of a pair at t, each 1.1 m from the grip."""
    (p, d), (q, e) = a.weapon(t), b.weapon(t)
    q, e = (-q[0], -apart - q[1], q[2]), (-e[0], -e[1], e[2])
    best = 9.0
    for i in range(111):
        x = add(p, d, i / 100)
        s = max(0.0, min(1.1, dot(sub(x, q), e)))
        best = min(best, norm(sub(x, add(q, e, s))))
    return best


def degrees(a, b):
    c = (sum(dot(x, y) for x, y in zip(a, b)) - 1) / 2
    return math.degrees(math.acos(max(-1.0, min(1.0, c))))


LENGTH = {"Greatsword": 1.43, "Spear": 1.76, "Sword": 0.81, "Shield": 0.81}  # grip to point; a longsword is 1.07


def grip_z(clip, t): return clip.weapon(t)[0][2]


def check():
    bad = []
    for c in CLIPS.values():
        fs = frames(c)
        reach = max((max(f[1][2]), f[0]) for f in fs)
        grip = 0.0
        if c.two:
            grip = max(norm(sub(add(f[1][3]["Right"], f[1][4], -c.value("gap", min(f[0], c.length))[0]), f[1][3]["Left"])) for f in fs)
        jump = max((degrees(p[1][0][b], q[1][0][b]), q[0], b) for p, q in zip(fs, fs[1:]) for b in PARENT)
        blade = LENGTH.get(c.name.split("_")[0], 1.07)
        low = min(((grip_z(c, t) + blade * c.weapon(t)[1][2]), t) for t in (min(f[0], c.length) for f in fs))
        first, last = fs[0][1][0], fs[-1][1][0]
        ends = c.loop or not isinstance(c, Bout) and all(k[-1][1] == k[0][1] for k in c.keys.values())
        home = max(degrees(first[b], last[b]) for b in PARENT) if ends else 0.0
        print(f"{c.name:26} {c.length:5.2f} s  reach miss {reach[0] * 100:4.1f} cm at {reach[1]:.2f}  hands off the shaft {grip * 100:4.1f} cm  fastest turn {jump[0]:4.0f} deg/frame ({jump[2]} at {jump[1]:.2f})  ends {home:3.1f} deg off  lowest tip {low[0] * 100:3.0f} cm at {low[1]:.2f}")
        if reach[0] > 0.03 or grip > 0.03 or jump[0] > 60 or home > 2 or low[0] < -0.05:
            bad.append(c.name)
    for a, b, t, apart in CONTACTS:
        gap = blade_gap(a, b, t, apart)
        print(f"{a.name} meets {b.name} at {t:.2f} s: {gap * 100:.1f} cm apart")
        if gap > 0.03:
            bad.append(f"{a.name}@{t}")
    print("look at: " + ", ".join(bad) if bad else "all good")
    return 1 if bad else 0


def main():
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("-o", "--out", type=Path)
    ap.add_argument("--only", help="clip names, joined by commas")
    ap.add_argument("--without", help="all clips but these")
    ap.add_argument("--prop", choices=PROPS, help="put a weapon in the right hand, to look at a clip")
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--fps", type=int, default=FPS, help="poses a second (30, or 60 for a film at 60)")
    args = ap.parse_args()
    globals()["FPS"] = args.fps
    build()
    if args.check:
        return check()
    if not args.out:
        ap.error("-o FILE.sculta or --check")
    without = (args.without or "").split(",")
    names = args.only.split(",") if args.only else [n for n in CLIPS if n not in without]
    args.out.write_text(script(names, args.prop), encoding="utf8", newline="\n")
    print(f"{args.out}: {len(names)} clips")
    return 0


if __name__ == "__main__":
    sys.exit(main())
