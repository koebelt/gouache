# Match `01_tinyglade_town` iter 23

Gated regions pass: **NO**

## whole_frame FAIL

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 6.429 | <= 6 | **x** |
| l_hist_emd | 0.646 | 0.769 | 0.126 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.084 | 0.103 | 0.828 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 0.744 | <= 0.6 | **x** |
| shadow_light_ratio | 0.452 | 0.548 | 0.096 | <= 0.08 | **x** |
| warm_cool_sep | 0.066 | 0.020 | 0.046 | <= 0.025 | **x** |
| local_contrast | 0.045 | 0.011 | 0.252 | ratio in [0.7, 1.45] | **x** |
| edge_density | 0.535 | 0.079 | 0.147 | ratio in [0.6, 1.7] | **x** |
| spectrum_rms | 0.000 | 0.000 | 0.183 | <= 0.45 | ok |

## backdrop_haze FAIL (gated)

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 7.999 | <= 6 | **x** |
| l_hist_emd | 0.788 | 0.815 | 0.059 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.091 | 0.063 | 1.690 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 1.166 | <= 0.6 | **x** |
| shadow_light_ratio | 0.723 | 0.985 | 0.262 | <= 0.08 | **x** |
| warm_cool_sep | 0.037 | 0.003 | 0.033 | <= 0.025 | **x** |
| local_contrast | 0.031 | 0.001 | 0.043 | ratio in [0.7, 1.45] | x (info) |
| edge_density | 0.444 | 0.000 | 0.000 | ratio in [0.6, 1.7] | x (info) |
| spectrum_rms | 0.000 | 0.000 | 2.727 | <= 0.45 | x (info) |

## shadow_edge FAIL (gated)

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 4.853 | <= 6 | ok |
| l_hist_emd | 0.609 | 0.549 | 0.093 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.087 | 0.072 | 0.929 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 0.897 | <= 0.6 | **x** |
| shadow_light_ratio | 0.473 | 0.593 | 0.120 | <= 0.08 | **x** |
| warm_cool_sep | 0.063 | 0.032 | 0.031 | <= 0.025 | **x** |
| local_contrast | 0.041 | 0.015 | 0.363 | ratio in [0.7, 1.45] | x (info) |
| edge_density | 0.527 | 0.146 | 0.278 | ratio in [0.6, 1.7] | x (info) |
| spectrum_rms | 0.000 | 0.000 | 2.109 | <= 0.45 | x (info) |

## grass_with_bounce_light FAIL (gated)

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 2.655 | <= 6 | ok |
| l_hist_emd | 0.777 | 0.801 | 0.035 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.121 | 0.128 | 1.206 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 0.565 | <= 0.6 | ok |
| shadow_light_ratio | 0.729 | 0.816 | 0.087 | <= 0.08 | **x** |
| warm_cool_sep | -0.010 | 0.016 | 0.026 | <= 0.025 | **x** |
| local_contrast | 0.049 | 0.013 | 0.255 | ratio in [0.7, 1.45] | x (info) |
| edge_density | 0.616 | 0.100 | 0.162 | ratio in [0.6, 1.7] | x (info) |
| spectrum_rms | 0.000 | 0.000 | 0.995 | <= 0.45 | x (info) |

## tree_canopy FAIL

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 6.876 | <= 6 | **x** |
| l_hist_emd | 0.664 | 0.819 | 0.156 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.082 | 0.070 | 1.257 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 0.499 | <= 0.6 | ok |
| shadow_light_ratio | 0.473 | 0.786 | 0.314 | <= 0.08 | **x** |
| warm_cool_sep | 0.070 | -0.023 | 0.094 | <= 0.025 | **x** |
| local_contrast | 0.042 | 0.006 | 0.145 | ratio in [0.7, 1.45] | **x** |
| edge_density | 0.499 | 0.034 | 0.067 | ratio in [0.6, 1.7] | **x** |
| spectrum_rms | 0.000 | 0.000 | 0.685 | <= 0.45 | **x** |

## stone_wall_base FAIL

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 3.053 | <= 6 | ok |
| l_hist_emd | 0.671 | 0.732 | 0.069 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.079 | 0.105 | 0.819 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 1.367 | <= 0.6 | **x** |
| shadow_light_ratio | 0.532 | 0.518 | 0.014 | <= 0.08 | ok |
| warm_cool_sep | 0.011 | 0.001 | 0.011 | <= 0.025 | ok |
| local_contrast | 0.039 | 0.025 | 0.636 | ratio in [0.7, 1.45] | **x** |
| edge_density | 0.466 | 0.180 | 0.385 | ratio in [0.6, 1.7] | **x** |
| spectrum_rms | 0.000 | 0.000 | 0.367 | <= 0.45 | ok |

## roof_teal_slates FAIL

| metric | ref | ours | distance | limit | |
|---|---|---|---|---|---|
| palette_de | 0.000 | 0.000 | 6.434 | <= 6 | **x** |
| l_hist_emd | 0.656 | 0.740 | 0.090 | <= 0.035 | **x** |
| chroma_hist_l1 | 0.061 | 0.087 | 0.881 | <= 0.5 | **x** |
| hue_hist_l1 | 0.000 | 0.000 | 1.209 | <= 0.6 | **x** |
| shadow_light_ratio | 0.495 | 0.576 | 0.081 | <= 0.08 | **x** |
| warm_cool_sep | 0.052 | 0.036 | 0.016 | <= 0.025 | ok |
| local_contrast | 0.072 | 0.015 | 0.205 | ratio in [0.7, 1.45] | **x** |
| edge_density | 0.658 | 0.093 | 0.141 | ratio in [0.6, 1.7] | **x** |
| spectrum_rms | 0.000 | 0.000 | 0.931 | <= 0.45 | **x** |

