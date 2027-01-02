# fields.awk: Pick out columns from a file separated by colons and print them
# in a new order.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -F: -f examples/fields.awk examples/data/plants.txt
#
# It prints:
#
#     Plant | Light | Section
#     Lavender | Sunny | Herbs
#     Boston fern | Shade | Foliage
#     Rosemary | Sunny | Herbs
#     Hosta | Shade | Foliage
#     Sunflower | Sunny | Flowers

BEGIN {
    # BEGIN runs once, before any input is read.
    # OFS is the text that print puts between values separated by commas.
    OFS = " | "
    print "Plant", "Light", "Section"
}

# Each line of the sample file has four fields, separated by colons:
#   code:plant:section:light
# The -F: option on the command line sets the input field separator to a
# colon.
# Spaces inside a field, as in "Boston fern", then stay part of that field.
{
    # $1, $2 and so on are the fields of the current line, counted from 1.
    # Leave out the code ($1) and print the other fields in a different order.
    # To change which columns appear, add, remove or rearrange these fields,
    # and change the headings above to match.
    print $2, $4, $3
}
