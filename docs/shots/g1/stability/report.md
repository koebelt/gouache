# Temporal stability (60 frames, 960x540, GI Screen)

| run | mean abs ΔY per frame | p95 |
|---|---|---|
| static camera (temporal noise) | 0.0015 | 0.0022 |
| orbit 1°/frame | 0.0080 | 0.0101 |

Motion error (last orbit frame vs converged still, mean abs ΔY): 0.0027
Sharpness in motion (gradient energy moving / still, 1 = no softening): 1.058
