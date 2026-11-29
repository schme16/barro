"""Which body part each point of a base body is in, from a few landmarks (Blender space: x across, y back, z up, in metres)."""
import numpy as np

HEAD, TORSO, ARMS, HANDS, LEGS, FEET = 1, 2, 3, 4, 5, 6

def seg_dist(p, a, b):
    ab = b - a; t = np.clip(((p - a) @ ab) / (ab @ ab), 0, 1)
    c = a + t[:, None] * ab
    return np.linalg.norm(p - c, axis=1), t

def label_points(co, lm):
    """lm: dict of landmarks for one body. Returns a label (1..6) for every point."""
    p = co.copy(); p[:, 0] = np.abs(p[:, 0])
    n = len(p)
    # the arm as a bent bone: shoulder, elbow, wrist, fingertip; a radius at each
    pts = [np.array(v, float) for v in lm['arm']]; rad = lm['arm_r']
    best = np.full(n, np.inf); bt = np.zeros(n); bseg = np.zeros(n, int)
    for i in range(3):
        d, t = seg_dist(p, pts[i], pts[i + 1])
        r = rad[i] + (rad[i + 1] - rad[i]) * t
        dn = d / r
        better = dn < best
        best = np.where(better, dn, best); bt = np.where(better, t, bt); bseg = np.where(better, i, bseg)
    # distance to the trunk, as an ellipse about the vertical middle line, normalised the same way
    tx, ty = lm['trunk_rx'], lm['trunk_ry']
    trunk = np.sqrt((p[:, 0] / tx) ** 2 + ((p[:, 1] - lm['trunk_y']) / ty) ** 2)
    lab = np.full(n, TORSO)
    arm_like = (best * lm.get('arm_bias', 1.0) < trunk) & (p[:, 2] < lm['shoulder_z'])
    lab[arm_like] = ARMS
    # a hand is whatever lies past the wrist plane, within reach of the line the fingers point along
    W, T = pts[2], pts[3]
    axis = (T - W) / np.linalg.norm(T - W)
    rel = p - W; along = rel @ axis
    off = np.linalg.norm(rel - along[:, None] * axis, axis=1)
    hand_like = (along > 0) & (off < lm.get('hand_r', 0.13)) & (p[:, 2] < lm['wrist_top']) & (p[:, 0] > lm['hand_x'])
    lab[hand_like] = HANDS
    leg_like = (p[:, 2] < lm['crotch_z']) & ~arm_like & ~hand_like & ~((best < 1.6) & (p[:, 2] > 0.5))
    lab[leg_like] = LEGS
    lab[(p[:, 2] < lm['ankle_z']) & (lab == LEGS)] = FEET
    lab[(p[:, 2] > lm['neck_z']) ] = HEAD
    return lab
