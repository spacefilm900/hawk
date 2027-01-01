# log-summary.awk: Summarise a web server log by counting visits in each hour
# and for each status code.
#
# Run this from the top folder of the hawkr repository:
#
#     hawkr -f examples/log-summary.awk examples/data/access.log
#
# It prints:
#
#     Visits by hour
#     09:00    3
#     10:00    4
#     11:00    1
#
#     Visits by status code
#     200      5
#     404      2
#     500      1
#
#     Total visits: 8
#
# Each line is one visit to a website, with the date, time, request type,
# page and status code. The status code says what happened: 200 means
# success, 404 means the page wasn't found, and 500 means a server error.
# This example assumes the visits are in time order and all on the same day.
{
    # $2 is the time, such as 09:02:11. substr takes part of a piece of text:
    # start at character 1 and take 2 characters, giving the hour, 09.
    hour = substr($2, 1, 2)
    status = $5

    # Remember the order in which each hour and status first appears.
    # Looping through an AWK array doesn't guarantee an order, so these
    # numbered lists let us print the same order every time.
    if (!(hour in visits_by_hour)) {
        hour_count += 1
        hour_order[hour_count] = hour
    }
    if (!(status in visits_by_status)) {
        status_count += 1
        status_order[status_count] = status
    }

    # Each hour and each status has its own counter.
    # An array stores values under keys, such as "09" or "404".
    visits_by_hour[hour] += 1
    visits_by_status[status] += 1
}

END {
    print "Visits by hour"
    for (i = 1; i <= hour_count; i++) {
        hour = hour_order[i]
        printf "%s:00  %3d\n", hour, visits_by_hour[hour]
    }

    print ""
    print "Visits by status code"
    for (i = 1; i <= status_count; i++) {
        status = status_order[i]
        printf "%s    %3d\n", status, visits_by_status[status]
    }

    print ""
    print "Total visits:", NR
}
