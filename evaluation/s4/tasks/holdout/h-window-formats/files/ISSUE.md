# Pickup booking rejects windows customers type

From: dispatch team

The booking form passes the pickup window straight to `parse_window`, which
only accepts `09:00-11:00`. Customers keep getting errors. What they type:

- `9-11`
- `9am-11am`
- `09:00–11:00` (with an en dash, pasted from email)
- `14:30-16`
- `noon-2pm`
- `9:30 am - 11 am`

All of these should be accepted. Bare hours like `9` mean 9:00; `2pm` is
14:00. Windows that end before they start, times that don't exist
(`25:00`, `9:75`) and anything we can't read must still raise ValueError.
