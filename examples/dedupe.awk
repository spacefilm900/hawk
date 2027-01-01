# dedupe.awk: Print each line only the first time it appears, keeping the
# original order.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/dedupe.awk examples/data/visitors.txt
#
# It prints:
#
#     Orchard
#     Glasshouse
#     Rose garden
#     Pond
#     Kitchen garden
#
# AWK keeps arrays for the whole run, so the array seen remembers every
# line it has printed. Here each complete line, $0, is used as a key.
{
    # "$0 in seen" is true if this exact line has already been stored.
    # The ! means "not", so the block runs only for a line we haven't seen.
    if (!($0 in seen)) {
        print $0

        # Remember the line. The value 1 doesn't matter here; only the
        # presence of the key matters when we check later lines.
        seen[$0] = 1
    }
}

# The output keeps the order in which lines first appeared. Two lines must
# be exactly the same to count as duplicates: capital letters and extra
# spaces make lines different. Unlike the usual uniq command, this finds
# duplicates even when other lines come between them.
