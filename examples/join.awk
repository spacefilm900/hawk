# join.awk: Combine a list of club members with their telephone numbers.
#
# The two files share a member code. Give the members file first.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/join.awk examples/data/members.txt examples/data/phones.txt
#
# It prints:
#
#     Name | Class | Telephone
#     Lena Hart | Painting | 01632 960143
#     Ada Flint | Photography | 01632 960275
#     Mira Vale | Ceramics | 01632 960318
#     Theo Marsh | Woodwork | 01632 960462

BEGIN {
    # Both files use colons between fields, and the first field of each
    # is the member's code. That shared code connects the two files.
    FS = ":"
    OFS = " | "
    print "Name", "Class", "Telephone"
}

# Give the members file first and the telephone file second.
# NR counts lines across all the input. FNR counts lines in the current file,
# starting again at 1 whenever AWK opens another file.
# While reading the first file, the two counters are equal. When the second
# file starts, FNR goes back to 1 but NR carries on, so they differ.
# The first file must contain at least one line; otherwise AWK would treat
# the second file as the first.
NR == FNR {
    # Store each member in arrays, which hold values under a key: here, the
    # member's code. Each member should appear only once in the first file.
    names[$1] = $2
    classes[$1] = $3

    # next moves on to the next input line, skipping the rule below.
    next
}

# Only lines from the second file reach this rule.
{
    # Look up the code from this telephone entry in the saved members.
    if ($1 in names) {
        print names[$1], classes[$1], $2
    } else {
        # Report an unknown code rather than silently losing the entry.
        print "Unknown member " $1, "", $2
    }
}

# The output follows the order of the telephone file. Members who have no
# telephone entry, such as Owen Brooks in the sample, don't appear.
