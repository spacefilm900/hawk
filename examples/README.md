# Example programs

These small programs show how to use AWK, a language for working with text.
Each one starts with a short explanation, the command to run it and what it
prints. The comments inside explain how it works, so you can start with any
of them.

The sample input files are in [data/](data/), and all of their contents are
invented. Run the commands from the top folder of the hawkr repository (the
folder containing hawkr's main README). These commands assume hawkr is
installed. If you built hawkr from source without installing it, use
`target/release/hawkr` in place of `hawkr`.

1. [count.awk](count.awk): count the lines, words and characters in a file.
2. [sum-column.awk](sum-column.awk): add up a column of numbers and print the total and average.
3. [fields.awk](fields.awk): pick and reorder columns from a file separated by colons.
4. [grep-like.awk](grep-like.awk): print the lines matching a pattern, with their line numbers.
5. [word-freq.awk](word-freq.awk): count words and list the most common first.
6. [dedupe.awk](dedupe.awk): print each line only the first time it appears.
7. [join.awk](join.awk): combine two files using a code they share.
8. [report.awk](report.awk): print a neatly aligned table.
9. [between.awk](between.awk): print the sections between two marker lines.
10. [log-summary.awk](log-summary.awk): summarise a web server log by hour and status code.
11. [paragraphs.awk](paragraphs.awk): join the lines of each paragraph into a single line.

These programs follow the POSIX standard and work with other standard AWK
implementations. `word-freq.awk` also uses the system's `sort` command.
