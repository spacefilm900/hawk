# grep-like.awk: Print each line that matches a pattern, together with its
# line number.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -v pattern=reading -f examples/grep-like.awk examples/data/notices.txt
#
# It prints:
#
#     2: Bring a book to the reading group on Tuesday.
#     3: The reading room will be closed on Wednesday morning.
#     6: On Friday, the reading group will discuss short stories.
#
# The -v option sets a variable before AWK starts reading the input.
# This program uses -v pattern=... to receive the pattern. Always give a
# pattern: an empty one matches every line.
#
# An AWK rule is a condition followed by an action in braces.
# ~ means "matches". The variable pattern holds a regular expression:
# a way of describing the text to look for. A plain word such as reading
# finds that text anywhere in the line. You can also look for alternatives,
# such as -v 'pattern=maps|lecture', meaning maps or lecture.
# The search treats capital letters and small letters as different.
$0 ~ pattern {
    # NR is the number of lines read. If you give several files, the count
    # continues from one file into the next; use FNR instead to start again
    # at 1 for each file.
    # Writing values next to each other with no comma joins them directly,
    # so this prints, for example, "2: Bring a book...".
    print NR ": " $0
}
