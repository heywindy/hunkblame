# hunkblame

Someone changed four places in a query, and some rows came out different.
Which edit did what?

`hunkblame` reruns the script with each edit switched on and off, then writes
the cause next to every changed row: one edit, several edits that only work
together, or several edits that are each enough. It works with any script that
can print CSV.

## Try it

Needs only `sqlite3`, which macOS already has. Paste this into a terminal:

```sh
cd "$(mktemp -d)"
sqlite3 shop.db "create table orders(id, customer, status, amount);
insert into orders values (1, 'an', 'paid', 100), (2, 'binh', 'paid', 0),
  (3, 'chi', 'settled', 50), (4, 'dung', 'refunded', 70), (5, 'em', 'settled', 0);"
cat > old.sql <<'SQL'
select id,
       upper(customer) as customer,
       amount as total
from orders
where status = 'paid'
  and amount > 0;
SQL
cat > new.sql <<'SQL'
select id,
       trim(upper(customer)) as customer,
       amount * 2 as total
from orders
where status in ('paid', 'settled')
  and amount >= 0;
SQL
hunkblame old.sql new.sql --key id --run 'sqlite3 -csv -header shop.db < {file}'
```

It prints:

```text
4 changes, 4 edits, 12 runs

because of #2 (1 key)
  #2 new.sql:3
    -        amount as total
    +        amount * 2 as total
  id=1  total: 100 -> 200

because of #3 (1 key)
  #3 new.sql:5
    - where status = 'paid'
    + where status in ('paid', 'settled')
  id=3  added (1 row)

because of #4 (1 key)
  #4 new.sql:6
    -   and amount > 0;
    +   and amount >= 0;
  id=2  added (1 row)

needs all of: #3 and #4 (1 key)
  #3 new.sql:5
    - where status = 'paid'
    + where status in ('paid', 'settled')
  #4 new.sql:6
    -   and amount > 0;
    +   and amount >= 0;
  id=5  added (1 row)

no effect on the compared rows and columns, applied alone or left out (row order is not compared)
  #1 new.sql:2
    -        upper(customer) as customer,
    +        trim(upper(customer)) as customer,
```

Row 5 is the one that is easy to miss in review: neither edit adds it, both
together do.

## Install

```sh
cargo install --path .
```

macOS and Linux. Commands run through `sh`.

## Use it on your own script

Compare one file with its version on `main`:

```sh
hunkblame <(git show main:q.sql) q.sql --key id --run 'psql -X --csv -f {file}'
```

`{file}` becomes the path of each version of the script. The command runs in
the current directory, so relative data paths keep working. A Python script
that imports a module next to it needs `PYTHONPATH=. python3 {file}`.

### Changes in several files

With `--git`, the edits are everything that changed since your branch left
`main`, uncommitted and new files included. `--git HEAD` takes only uncommitted
work.

```sh
hunkblame --git main --key id --run \
  'cat models/stg_orders.sql models/fct_orders.sql | sqlite3 -csv -header shop.db'
```

```text
3 changes, 2 edits, 6 runs

because of #1 (1 key)
  #1 models/fct_orders.sql:3
    - where amount > 0
    + where amount >= 0
  id=2  added (1 row)

because of #2 (1 key)
  #2 models/stg_orders.sql:4
    - where status = 'paid';
    + where status in ('paid', 'settled');
  id=3  added (1 row)

needs all of: #1 and #2 (1 key)
  #1 models/fct_orders.sql:3
    - where amount > 0
    + where amount >= 0
  #2 models/stg_orders.sql:4
    - where status = 'paid';
    + where status in ('paid', 'settled');
  id=5  added (1 row)
```

Each run gets its own copy of the working directory, without `.git`. Use
relative paths in the command: an absolute path still leads to your own files.
Let git ignore your database; otherwise it counts as a new file, and the old
version runs without it. Leave the files alone while it runs.

Paths after the revision limit what counts as an edit, as in
`--git main models/ ':!models/old'`. All other files stay as they are now in
every run.

### In a pull request

`--format md` prints the same report as Markdown, to paste into a GitHub
comment. With the files of the first example:

```sh
sed 's/amount > 0/amount >= 0/' old.sql > small.sql
hunkblame old.sql small.sql --key id --format md \
  --run 'sqlite3 -csv -header shop.db < {file}'
```

````markdown
**1 change, 1 edit, 4 runs**

hunkblame ran the code with each edit applied alone and with each edit left out, to find which edit changed which row. Rows are matched by `id`.

### Because of edit 1 (1 key)

Edit 1, `small.sql:6`

```diff
-   and amount > 0;
+   and amount >= 0;
```

| `id` | What changed | Before | After |
| --- | --- | --- | --- |
| `2` | added | 0 rows | 1 row |
````

Names and values are printed as code, so that `@name` or `#3` in your data
becomes no mention and no link. A report too long for one comment loses whole
sections from the end, and its last line says how many.

### Options

| Option | Meaning |
|---|---|
| `--git REV [PATH]...` | Take the edits from git instead of two files. |
| `--key id[,col]` | Columns that identify a row. Several rows may share a key. |
| `--run CMD` | Shell command that prints CSV with a header line. |
| `--format md` | The report as Markdown, for a pull request. |
| `--json` | The full report as JSON, short for `--format json`. |
| `--timeout 60` | Seconds allowed for each run. |
| `--max-runs 300` | Most runs of the command. |

Exit code: 0 no change, 1 changed, 2 error, like `diff`.

## Read the report

| It says | It means |
|---|---|
| because of #1 | This edit alone makes the change, and without it the change is gone. |
| needs all of: #1 and #2 | None of them is enough alone. Take any one out and the change is gone. |
| any one is enough: #1 or #2 | Each makes the change alone, so undoing one of them does not undo it. |
| mixed | None of the above. The report says which edits are enough alone and which are needed. |
| #1+#3 | One of these edits does not run without the other, so they count as one. |
| #1+#3 (not minimal) | The group could be split: each part runs alone and can be left out. |
| #1+#3 (not checked) | The run limit was reached before the group could be checked. |
| no effect | The output is the same with this edit alone as with none, and the same without it as with all. |
| masked | The key ends up unchanged, but only because one edit cancels another. |
| overridden | The edit does something alone or when left out, but no reported change needs it. |
| unexplained | The edit does not run alone or cannot be left out, and `--max-runs` was too low to find out why. |
| trial runs that failed | Which combinations did not run, and the first error of each. |

Characters that cannot be seen are written out: a space that does not break
appears as `\u{a0}`.

## Cost and limits

- N edits usually take 2N + 4 runs (one edit 4, two edits 6). When edits depend
  on each other it can take more, up to `--max-runs`. Use a sample or a
  development database if runs are slow or cost money. At most 64 edits.
- 100,000 changed rows of 5 columns with 4 edits took 3 seconds and 210 MB on
  an M2 Pro. The 12 runs of the query were 0.7 seconds of that.
- Your command really runs. Use read-only queries.
- Edits are tried alone and left out, not in every combination. A change that
  needs, say, any two out of three edits is reported as mixed.
- "No effect" is about the data you ran on, not about the logic. Row order is
  not compared.
- Edits that do not run alone are grouped by trial. With 6 or more edits, some
  of which need others, a group can be smaller than the real set of dependent
  edits. Such a group still runs alone and can be left out; the report just
  does not tell the whole relation. A group can also be too large. Every single
  edit in it, and every pair in a group of four, is then tried apart, and the
  group is marked if that works; other ways to split a group of five or more are
  not tried.
- The old and the new version run twice, first and last. Columns and keys that
  differ between the two runs, such as `random()` or a load time, are left out
  and listed. One such cell is enough to leave out its column. A tie in
  `order by ... limit` may slip through.
- When several rows share a key, they are compared as whole rows.
- In a pipe the shell only reports the last command. If the first one fails,
  as in `sqlite3 ... | cat`, that looks like an output without rows.
- CSV cannot tell NULL from an empty string.

## Development

`cargo test` runs the tests. `python3 tests/mutants.py` breaks the source in 13
ways and checks that the tests notice each one.

## License

MIT or Apache-2.0, at your option.
