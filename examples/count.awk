# count.awk: Count the lines, words and characters in a text file, as the wc
# command does.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/count.awk examples/data/garden.txt
#
# It prints:
#
#     Lines: 6
#     Words: 36
#     Characters: 188
#
# AWK normally reads the input one line at a time. The current line is kept
# in $0, without the newline character that marks the end of the line.
# Text after # is a comment, which AWK ignores.
# A block with no condition before it, like this one, runs for every line.
{
    # By default, AWK splits each line into fields at spaces and tabs.
    # NF is the number of fields in the current line, so here it counts words.
    # += adds to the value already stored in a variable.
    words += NF

    # length() gives the number of characters in the line. We add one more
    # for the newline at the end, which wc includes in its count.
    # This assumes every line, including the last, ends with a newline.
    characters += length($0) + 1
}

# END runs once, after AWK has read all the input. NR is a built-in counter:
# AWK adds one to it for every line it reads, so at the end NR is the number
# of lines.
END {
    # Variables that have never been set count as zero in arithmetic.
    # Adding zero makes sure that an empty file prints 0 rather than nothing.
    print "Lines:", NR
    print "Words:", words + 0
    print "Characters:", characters + 0
}
