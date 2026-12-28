# hunkblame

Someone changed four places in a query, and some rows came out different.
Which edit did what?

`hunkblame` reruns the script with each edit switched on and off, then lists
the changed rows under their cause: one edit, several edits that only work
together, or several edits that are each enough. It works with any script that
can print CSV.

## Install

Needs [Rust](https://rustup.rs).

```sh
cargo install --locked --git https://github.com/windyboy03/hunkblame --tag v0.1.0
```

So far it has been tried on macOS only, with `sqlite3`, Python and shell
scripts.

## Try it

This uses `sqlite3`, which macOS already has. Paste it into a terminal:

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

## Use it on your own script

Compare one file with its version on `main`:

```sh
hunkblame <(git show main:q.sql) q.sql --key id \
  --run 'sqlite3 -csv -header shop.db < {file}'
```

`{file}` becomes the path of each version of the script. The command runs
through `sh` in the current directory, so relative data paths keep working. A
Python script that imports a module next to it needs
`PYTHONPATH=. python3 {file}`.

The command has to fail when the script fails. `psql`, for example, carries on
after an error unless you add `-v ON_ERROR_STOP=1`.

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

Each run gets its own copy of the working directory: ignored files too, but not
`.git`. Use relative paths in the command. An absolute path still leads to your
own files, and so does a link that points outside the repository. Let git
ignore your database; otherwise it counts as a new file, and the old version
runs without it. Leave the files alone while it runs.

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
| `--jobs 1` | Runs at the same time. Keep 1 if the command writes to anything shared. |

Exit code: 0 no change, 1 changed, 2 error, like `diff`.

## Read the report

| It says | It means |
|---|---|
| because of #1 | This edit alone makes the change, and without it the change is gone. |
| needs all of: #1 and #2 | None of them is enough alone. Take any one out and the change is gone. Whether they are enough without the other edits is not tried. |
| any one is enough: #1 or #2 | Each makes the change alone, so undoing one of them does not undo it. |
| mixed | None of the above. The report says which edits are enough alone and which are needed. |
| #1+#3 | One of these edits does not run without the other, so they count as one. |
| #1+#3 (not minimal) | The group could be split: each part runs alone and can be left out. |
| #1+#3 (not checked) | The run limit was reached before the group could be checked. |
| no effect | The output is the same with this edit alone as with none, and the same without it as with all. |
| masked | The key ends up unchanged, but only because one edit cancels another. |
| overridden | The edit does something alone or when left out, but no reported change needs it. This is also said of an edit that only decides values in added rows. |
| unexplained | The edit does not run alone or cannot be left out, and `--max-runs` was too low to find out why. |
| trial runs that failed | Edits that do not run alone or cannot be left out, and the first error of each. |

Characters that cannot be seen are written out: a space that does not break
appears as `\u{a0}`.

## Cost and limits

- Your command really runs, many times. Use read-only queries. Ctrl-C stops
  what is running and removes the temporary files.
- N edits usually take 2N + 4 runs (one edit 4, two edits 6). When edits depend
  on each other it can take more, up to `--max-runs`. Use a sample or a
  development database if runs are slow or cost money. At most 64 edits.
- 100,000 rows with 4 changed values each, from 4 edits, took about 3 seconds
  and 350 MB on an M2 Pro. The 12 runs of the query were 0.8 seconds of that.
- A changed line is one edit. Lines added or deleted right next to it are an
  edit of their own only if the changed line shares enough words with the old
  one; otherwise the whole block is one edit. An unchanged line in between
  always keeps two edits apart.
- Edits are tried alone and left out, not in every combination. A change that
  needs, say, any two out of three edits is reported as mixed.
- There is one section for each different cause. Many filters over the same rows
  make a long report: 8 changed filters on 5,000 rows gave 255 sections.
- An added row is explained by its presence only. Which edits gave it its values
  is not said.
- "No effect" is about the data you ran on, not about the logic. Row order is
  not compared. If neither version prints a row, there is nothing to compare,
  and the answer is "0 changes".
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
- If only one version has Windows line ends, a value with a line break inside
  changes with them, and an edit elsewhere can get the blame.
- In a pipe the shell only reports the last command. If the first one fails,
  as in `sqlite3 ... | cat`, that looks like an output without rows.
- CSV cannot tell NULL from an empty string.

## Development

`cargo test` runs the tests. `python3 tests/mutants.py` breaks the source in 14
ways and checks that the tests notice each one.

## License

MIT or Apache-2.0, at your option.
