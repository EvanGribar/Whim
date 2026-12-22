# Revenue command rejects dates people actually type

Reported by: finance team (Maria, Tom)

`python -m ledgerly revenue` only understands `2024-03-01` and `3/1/2024`. Our
users paste dates from emails and spreadsheets and keep getting
"unrecognized date". Things we've seen people type in the last month:

- `March 1, 2024`
- `Mar 1 2024`
- `1 March 2024`
- `2024/03/01`
- `today` (for the end of the range)

Please make the command accept these. Month names should not be case
sensitive ("MARCH 1, 2024" happened too). Anything genuinely ambiguous or
invalid should still be rejected with a clear error, not silently guessed.
