# Where this came from

The C in this directory is doomgeneric, <https://github.com/ozkl/doomgeneric>,
commit `dcb7a8dbc7a16ce3dda29382ac9aae9d77d21284`, copied unchanged in the
commit that added it. Every change made for GOM since is a later commit, so
`git log -p doom/c` is the complete list of what was done to it.

It is GPL-2 (see `../LICENSE`), and it is built into its own program,
`gom-doom`, which the server runs as a separate process and talks to over a
pipe. None of it is linked into `gom`.

Only the files the stock Makefile builds are here, less the X11 front end.
