# sum-column.awk: Add up a column of numbers and print the total and the
# average.
#
# The first line of the input must contain column headings.
# To add up another column, such as the third, put -v col=3 before -f.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/sum-column.awk examples/data/rainfall.txt
#
# It prints:
#
#     Readings: 5
#     Total: 24.00
#     Average: 4.80

BEGIN {
    # Use -v on the command line to set col to a different column number.
    # If you don't give one, col is empty, so use the second column.
    if (col == "") {
        col = 2
    }
}

# The first line holds the column headings, not measurements.
# NR counts the lines read so far. next stops here and reads the next line.
NR == 1 {
    next
}

# NF is the number of fields on the line. A blank line has none, so skip it.
NF == 0 {
    next
}

# $col means the field whose number is stored in col. If col is 2, this is $2,
# the second field. Make sure that field contains a number: AWK treats
# ordinary text as zero when doing arithmetic.
{
    total += $col
    readings += 1
}

END {
    # Check for no readings before dividing, since dividing by zero is an
    # error.
    if (readings == 0) {
        print "No readings found."
    } else {
        # printf prints a value in a chosen format. %.2f means a number with
        # two digits after the decimal point, and \n starts a new line.
        print "Readings:", readings
        printf "Total: %.2f\n", total
        printf "Average: %.2f\n", total / readings
    }
}
