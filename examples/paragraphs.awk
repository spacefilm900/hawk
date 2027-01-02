# paragraphs.awk: Read paragraphs separated by blank lines and print each
# paragraph as a single line.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/paragraphs.awk examples/data/letters.txt
#
# It prints:
#
#     Paragraph 1 (13 words):
#     The footpath by the river is open again. Walkers can reach the mill.
#
#     Paragraph 2 (11 words):
#     The town hall will host a book sale on Saturday afternoon.
#
#     Paragraph 3 (12 words):
#     Bring spare bulbs and seeds to the gardening club. Everyone is welcome.

BEGIN {
    # RS, the record separator, tells AWK where one piece of input ends.
    # Normally AWK reads one line at a time. Setting RS to an empty string
    # makes it read a whole paragraph: one or more completely empty lines
    # separate paragraphs from each other.
    RS = ""
}

{
    # $0 now contains the whole paragraph, including the line breaks
    # between its lines. By default, AWK splits fields at spaces, tabs
    # and line breaks, so NF is the number of words in the paragraph.
    # Join those words with single spaces to put the paragraph on one line.
    text = $1
    for (i = 2; i <= NF; i++) {
        text = text " " $i
    }

    # NR counts the paragraphs read so far, because each paragraph is
    # now one record.
    print "Paragraph " NR " (" NF " words):"
    print text

    # Leave a blank line after each paragraph, so they remain easy to tell
    # apart.
    print ""
}
