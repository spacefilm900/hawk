# report.awk: Print a table of shopping items with the cost of each item and
# the grand total.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/report.awk examples/data/shop.txt
#
# It prints:
#
#     Item           Quantity    Price     Cost
#     -----------------------------------------
#     Notebook              3     2.50     7.50
#     Pencil               10     0.45     4.50
#     Sketchbook            2     6.80    13.60
#     Eraser                4     0.75     3.00
#     Paintbrush            1     3.20     3.20
#     -----------------------------------------
#     Total                               31.80

BEGIN {
    # Each input line is item:quantity:price of one item.
    FS = ":"

    # printf replaces each part starting with % with the next value.
    # %-14s prints text in a space 14 characters wide, lined up on the left.
    # %8s prints text 8 characters wide, lined up on the right.
    # Unlike print, printf doesn't end the line for you, so write \n to do so.
    printf "%-14s %8s %8s %8s\n", "Item", "Quantity", "Price", "Cost"
    print "-----------------------------------------"
}

{
    cost = $2 * $3
    total += cost

    # %.2f prints a number with two digits after the decimal point.
    # %8.2f also makes it 8 characters wide, lined up on the right.
    # %8d prints a whole number in 8 characters.
    # A value wider than its column is still printed in full, but the
    # columns then stop lining up. Widen the formats for longer item names.
    printf "%-14s %8d %8.2f %8.2f\n", $1, $2, $3, cost
}

END {
    # The last column holds the total cost of everything bought. The two empty
    # fields
    # in the middle keep the spacing the same as in the rows above.
    print "-----------------------------------------"
    printf "%-14s %8s %8s %8.2f\n", "Total", "", "", total
}
