# NeoTiles final capture — archived frames

Each manifest records the original frame names and order, the retained file
for each frame, and the SHA-256 of the original bytes. Use Python 3 from
the repository root to verify the retained files and recreate the sequence.

- [PPM manifest](ppm-frames.tsv) for 4 frames, with 2 distinct files.
  `python proof/restore-capture-series.py proof/neotiles_final/ppm-frames.tsv neotiles_final-ppm-restored`
- [PNG manifest](png-frames.tsv) for 4 frames, with 2 distinct files.
  `python proof/restore-capture-series.py proof/neotiles_final/png-frames.tsv neotiles_final-png-restored`

[Original files at the audited revision](https://github.com/guizmox/PocketHLE/tree/5f2d276adc6102bb981f067d0919e54a37184f38/proof/neotiles_final).

The PPM sequence shares its two retained frames with the [NeoTiles capture](../neotiles/).
