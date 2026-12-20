# Third-party notices

Rondi is licensed under MIT OR Apache-2.0 (see `LICENSE-MIT` and
`LICENSE-APACHE`). It contains material under other permissive licenses,
listed below: two parts derived from files of RRDtool 1.11.0, kept with
attribution (maintainer decision D3, recorded in `docs/provenance-audit.md`),
LC_TIME data from Unicode CLDR, and the Unicode Character Database tables
embedded by the `harfrust` dependency. The notices below reproduce the
upstream copyright lines and license text as required by those licenses.

## 1. rrdcached client: RRDtool client library (MIT)

Upstream: `src/rrd_client.c` in RRDtool 1.11.0.

Rondi code derived from it, in `crates/rondi-cli/src/main.rs`:

- `rrdcached_client_path`
- `translate_rrdcached_file_command`
- `connect_rrdcached`
- `split_rrdcached_network_address`

Upstream notice:

```text
RRDtool - src/rrd_client.c
Copyright (C) 2008-2013  Florian octo Forster

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to
deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or
sell copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS
IN THE SOFTWARE.

Authors:
  Florian octo Forster <octo at verplant.org>
  Sebastian tokkee Harl <sh at tokkee.org>
```

## 2. Decimal conversion: RRDtool strtod (BSD, 3-clause)

Upstream: `src/rrd_strtod.c` in RRDtool 1.11.0 (originally `strtod.c`, "Convert
string to double").

Rondi code derived from it:

- In `crates/rondi/src/rrd_number.rs`, only the decimal conversion
  `parse_rrd_decimal`, the wrappers `parse_rrd_number` and `rrd_strtodbl`
  that call it, and their special-spelling helper `parse_special`. The rest
  of that file (the `strtol` family) is not derived from it.
- `crates/rondi-cli/src/cparse.rs`

Upstream notice:

```text
rrd_strtod.c

strtod.c

Convert string to double

Copyright (C) 2002 Michael Ringgaard. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions
are met:

1. Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.
2. Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.
3. Neither the name of the project nor the names of its contributors
may be used to endorse or promote products derived from this software
without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
SUCH DAMAGE.
```

## 3. LC_TIME data: Unicode CLDR (Unicode License v3)

Upstream: the Unicode CLDR JSON data, release `49.0.0`
(<https://github.com/unicode-org/cldr-json>), files
`cldr-dates-full/main/<locale>/ca-gregorian.json`.

Rondi data derived from it, in `crates/rondi/src/locale/time_tables.rs`: the
tables `TIME_CS_CZ` through `TIME_BS_BA` (cs, da, fi, hu, ro, sk, nb, ca, hr,
sr, sl, lt, et, ka, ms, fil, ne, pa, gu, kn, ml, bs).

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 2015-2024 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.

SPDX-License-Identifier: Unicode-3.0
```

## 4. Text shaping tables: Unicode Character Database (Unicode License v3)

Upstream: the `harfrust` 0.16.2 crate, a dependency of the `rondi` crate for
graph text (see `docs/DEPENDENCIES.md`), embeds tables generated from Unicode
18.0.0 data files: `UnicodeData.txt`, `ArabicShaping.txt`, `Blocks.txt`,
`DerivedCoreProperties.txt`, `IndicPositionalCategory.txt`,
`IndicSyllabicCategory.txt` and `Scripts.txt` of the Unicode Character
Database, and `emoji-data.txt` of Unicode Technical Standard #51
(<https://www.unicode.org/Public/>). The tables are compiled into Rondi's
binaries and library.

```text
UNICODE LICENSE V3

COPYRIGHT AND PERMISSION NOTICE

Copyright © 1991-2026 Unicode, Inc.

NOTICE TO USER: Carefully read the following legal agreement. BY
DOWNLOADING, INSTALLING, COPYING OR OTHERWISE USING DATA FILES, AND/OR
SOFTWARE, YOU UNEQUIVOCALLY ACCEPT, AND AGREE TO BE BOUND BY, ALL OF THE
TERMS AND CONDITIONS OF THIS AGREEMENT. IF YOU DO NOT AGREE, DO NOT
DOWNLOAD, INSTALL, COPY, DISTRIBUTE OR USE THE DATA FILES OR SOFTWARE.

Permission is hereby granted, free of charge, to any person obtaining a
copy of data files and any associated documentation (the "Data Files") or
software and any associated documentation (the "Software") to deal in the
Data Files or Software without restriction, including without limitation
the rights to use, copy, modify, merge, publish, distribute, and/or sell
copies of the Data Files or Software, and to permit persons to whom the
Data Files or Software are furnished to do so, provided that either (a)
this copyright and permission notice appear with all copies of the Data
Files or Software, or (b) this copyright and permission notice appear in
associated Documentation.

THE DATA FILES AND SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF
THIRD PARTY RIGHTS.

IN NO EVENT SHALL THE COPYRIGHT HOLDER OR HOLDERS INCLUDED IN THIS NOTICE
BE LIABLE FOR ANY CLAIM, OR ANY SPECIAL INDIRECT OR CONSEQUENTIAL DAMAGES,
OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS,
WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION,
ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THE DATA
FILES OR SOFTWARE.

Except as contained in this notice, the name of a copyright holder shall
not be used in advertising or otherwise to promote the sale, use or other
dealings in these Data Files or Software without prior written
authorization of the copyright holder.

SPDX-License-Identifier: Unicode-3.0
```

## 5. Verbatim CLI compatibility help and banner text

For byte-for-byte CLI and protocol help parity (`docs/provenance-audit.md` D2),
`rondi-cli` and `rondi-server` reproduce the help, usage and version banners
printed by the pinned upstream tools with their original copyright notices
preserved in the output:

- `rrdtool` command help pages (`crates/rondi-cli/src/help/*.txt` and English
  catalog entries): `Copyright by Tobias Oetiker`, from RRDtool 1.11.0 (GPL-2.0
  with FLOSS License Exception; see `COPYRIGHT` and `LICENSE-GPL-2.0`).
- `rrdcached -h` usage output (`crates/rondi-cli/src/rrdcached.rs`) and
  `rrdcached` `HELP` protocol tables
  (`crates/rondi-server/src/rrdcached/commands.rs`):
  `Copyright (C) 2008,2009 Florian octo Forster and Kevin Brintnall`, from
  RRDtool 1.11.0 `src/rrd_daemon.c` (GPL-2.0; see `LICENSE-GPL-2.0`).
- `rrdtool-proxy` / `rrdproxy` `--version` and `--help` output
  (`crates/rondi-cli/src/main.rs`):
  `Copyright (C) 2004-present The Cacti Group`, from Cacti `rrdtool-proxy.php`
  (GPL-2.0-or-later; see `LICENSE-GPL-2.0`).
