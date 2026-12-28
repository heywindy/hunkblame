# hunkblame

You changed five places in a query and 37 rows came out different. Which edit
did what?

`hunkblame` reruns the script with each edit switched on and off, then writes
the cause next to every changed row: one edit, several edits that only work
together, or several edits that are each enough. It works with anything that
prints CSV: SQL, dbt, pandas, a shell script.

## Example

`old.sql` and `new.sql` differ in four lines:

```console
$ hunkblame old.sql new.sql --key id --run 'sqlite3 -csv -header shop.db < {file}'
5 changes, 4 edits, 12 runs

because of #3 (1 key)
  #3  - where status = 'paid'
      + where status in ('paid', 'settled')
    id=3  added: 0 rows -> 1 row

because of #4 (1 key)
  #4  -   and amount > 0
      +   and amount >= 0
    id=2  added: 0 rows -> 1 row

needs all of: #1 and #2 (2 keys)
  #1  -          + 10
      +          + 20
  #2  -          - 0 as total
      +          - 5 as total
    id=1  total: "110" -> "115"
    id=6  total: "40" -> "45"

needs all of: #3 and #4 (1 key)
  #3  - where status = 'paid'
      + where status in ('paid', 'settled')
  #4  -   and amount > 0
      +   and amount >= 0
    id=5  added: 0 rows -> 1 row
```

Against the version on `main`:

```sh
hunkblame <(git show main:q.sql) q.sql --key id --run 'sqlite3 -csv -header shop.db < {file}'
```

## Install

```sh
cargo install --path .
```

macOS and Linux. The commands run through `sh`.

## Options

| Option | Meaning |
|---|---|
| `--key id[,col]` | Columns that identify a row. A key may have several rows. |
| `--run CMD` | Shell command that prints CSV with a header. `{file}` becomes the path of the script. |
| `--json` | Full report as JSON. |
| `--timeout 60` | Seconds allowed for each run. |

Exit code: 0 no change, 1 changed, 2 error, like `diff`.

## Reading the report

- **because of #1**: this edit alone makes the change, and without it the change is gone.
- **needs all of: #1 and #2**: neither is enough alone.
- **any one is enough: #1 or #2**: undoing one of them does not undo the change.
- **mixed**: none of the above; the report lists which edits are enough alone and which are needed.
- **#1+#3**: these edits do not run without each other, so they count as one.
- **no effect on this data**: the edit changes nothing, alone or with the others.
- **masked**: the key ends up unchanged, but only because one edit cancels another.

## Limits

- It runs the script about 2N + 4 times for N edits, more when edits depend on
  each other. At most 64 edits. Point it at a sample or a dev database.
- It runs your command for real. Use read-only queries.
- Each edit is tried alone and left out, not in every combination. Causes that
  need, say, exactly two out of three edits show up as `mixed`.
- "No effect" is about the data you ran on, not about the logic.
- Both versions run twice, and what differs between the two runs is ignored and
  listed. A tie in `order by ... limit` may not show up in two runs.
- Row order is not compared. CSV cannot tell NULL from an empty string.
- All outputs stay in memory: 200,000 rows of 2 columns and 4 edits take about
  0.8 GB.

## Development

`cargo test` runs the cases. `python3 tests/mutants.py` breaks the source in 12
ways and checks that the cases notice.

## License

MIT or Apache-2.0, at your option.
