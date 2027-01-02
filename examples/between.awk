# between.awk: Print the sections of a file between BEGIN REPORT and END
# REPORT lines.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/between.awk examples/data/bulletin.txt
#
# It prints:
#
#     BEGIN REPORT
#     The summer fair will take place on Saturday.
#     Stalls open at ten in the morning.
#     END REPORT
#     BEGIN REPORT
#     The reading group will meet on Tuesday evening.
#     Bring any book you have enjoyed recently.
#     END REPORT
#
# Two conditions separated by a comma make a range pattern.
# AWK starts selecting when a line matches the first condition, and stops
# after a line matches the second. It prints every line in between,
# including the two marker lines.
#
# Text between slashes describes a pattern to look for in the current line.
# ^ means the start of the line and $ means the end, so each marker must
# be the whole line, not just part of a longer line.
#
# After the end marker, AWK looks for another start marker, so this prints
# every section that is marked this way. If a section has no end marker,
# AWK continues to the end of the input.
/^BEGIN REPORT$/, /^END REPORT$/ {
    print $0
}
