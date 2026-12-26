# Viloka data and asset credits

## ERA5 demonstration

The recordings use daily means of [ERA5 pressure-level data](https://cds.climate.copernicus.eu/datasets/reanalysis-era5-pressure-levels?tab=overview) on a 0.5° grid. They show specific humidity and wind in January and February 2018, with humidity anomalies relative to 1991–2020. The 850 hPa specific humidity Hovmöller diagram spans 30°E–210°E and uses a 5°S–5°N average. The 20–100 day Lanczos filter uses daily data from 7 March 2017 through 25 December 2018.

Contains modified Copernicus Climate Change Service information 1991–2020. Neither the European Commission nor ECMWF is responsible for any use that may be made of the Copernicus information or data it contains.

## Wordmark

The Viloka banner uses custom lettering based on [Plus Jakarta Sans Bold](https://github.com/tokotype/PlusJakartaSans) by Gumpita Rahayu, released under the [SIL Open Font License 1.1](https://github.com/google/fonts/blob/main/ofl/plusjakartasans/OFL.txt). Copyright 2020 The Plus Jakarta Sans Project Authors.

## Fonts

Viloka embeds five font files under the SIL Open Font License 1.1. Each family's `OFL.txt` includes its copyright notice and license.

- [Inter 4.001](https://github.com/rsms/inter) — Copyright 2016 The Inter Project Authors (font metadata). Copyright 2020 The Inter Project Authors (OFL notice). Viloka uses regular and italic instances at weight 400 and optical size 14, plus a subset of the tabular digits. The derived font names include “Viloka”.
- [Noto Sans JP 2.004-H2](https://github.com/google/fonts/tree/66a36c8c94b1a5d992ee4e7f392fccfe4945767c/ofl/notosansjp) — Copyright 2014–2021 Adobe, with Reserved Font Name “Source”. Viloka uses a fixed instance at weight 400.
- [JetBrains Mono 2.304](https://github.com/JetBrains/JetBrainsMono/tree/v2.304) — Copyright 2020 The JetBrains Mono Project Authors. Viloka embeds the original Regular font.

## Colormaps

Viloka sampled each continuous colormap at 256 equally spaced positions, discarded the alpha channel, and rounded the RGB values to 8 bits per channel. The discrete precipitation scale retains its nine colors.

- kochi 0.1.0 (`b20460d`) — `cmthermal`, `vapor`, `diversus_v3`, `diversus_v4`, and `jma_precip`.
- [cmocean 4.0.3](https://matplotlib.org/cmocean/) — Copyright (c) 2015 Kristen M. Thyng. See `LICENSE-cmocean` and [Thyng et al. (2016)](https://doi.org/10.5670/oceanog.2016.66).
- [Matplotlib 3.11.2](https://matplotlib.org/stable/users/explain/colors/colormaps.html) — Copyright (c) 2012- Matplotlib Development Team; All Rights Reserved. See `LICENSE-matplotlib`.
- [ColorBrewer](https://colorbrewer2.org/) — Copyright (c) 2002 Cynthia Brewer, Mark Harrower, and The Pennsylvania State University. Viloka uses the Matplotlib versions of `YlGnBu`, `RdBu` (reversed), and `Blues`. See `LICENSE-ColorBrewer` and `LICENSE-Apache-2.0`.

## Coastlines

Made with [Natural Earth](https://www.naturalearthdata.com/about/terms-of-use/). Viloka uses the public-domain coastline datasets at scales of 1:10 million, 1:50 million, and 1:110 million. Coordinates are rounded to the nearest millionth of a degree, consecutive duplicate points are removed, and the resulting lines are compressed for storage.
