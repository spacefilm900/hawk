# word-freq.awk: Count how often each word appears, showing the most common
# words first.
#
# Each output line shows a count followed by the word.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/word-freq.awk examples/data/meadow.txt
#
# It starts by printing:
#
#       6 the
#       2 and
#       2 by
#       2 meadow
#       2 over
#       2 river
#
# The rest is omitted here.

BEGIN {
    # AWK itself has no sorting feature in the POSIX standard.
    # Linux and macOS provide the sort command, which keeps this program short.
    # -k1,1nr sorts by the first field as a number, largest first.
    # When two words have the same count, -k2,2 puts them in alphabetical order.
    # LC_ALL=C makes sort order the words the same way on every computer.
    sorter = "LC_ALL=C sort -k1,1nr -k2,2"
}

{
    # Work on a copy of the line, changing capital letters to small ones,
    # so that "Over" and "over" count as the same word.
    text = tolower($0)

    # gsub replaces every match of a pattern. Here, [^a-z]+ means one or
    # more characters that aren't letters from a to z. Changing those
    # characters to spaces separates words from punctuation.
    # This simple example recognises only the letters a to z, so accented
    # letters and apostrophes also split words.
    gsub(/[^a-z]+/, " ", text)

    # split breaks the text into pieces and stores them in the array words.
    # An array is a collection of values stored under names or numbers.
    # A single space as the separator splits on any run of spaces.
    count = split(text, words, " ")

    for (i = 1; i <= count; i++) {
        # AWK arrays can use text as the key. Each word gets its own count.
        # A count that doesn't exist yet starts at zero.
        frequency[words[i]] += 1
    }
}

END {
    # Visit every word stored in frequency. AWK doesn't promise any particular
    # order here, which is why the output goes through sort.
    for (word in frequency) {
        # | sends the printed text to the sorter command instead of the
        # screen.
        # Using the same command text each time keeps sending to one sort
        # program, which waits until it has received every line.
        # %3d prints the count as a whole number at least 3 characters wide.
        # %s prints the word as text, and \n ends the line.
        printf "%3d %s\n", frequency[word], word | sorter
    }

    # Closing the pipe tells sort that there is no more input. AWK waits
    # here until sort has printed the finished list.
    close(sorter)
}
