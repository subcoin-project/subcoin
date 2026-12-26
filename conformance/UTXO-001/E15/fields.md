# E15 · Maximum signed amount

FMT-U1 offsets are decimal. Slots list presence, satoshis, creation height and coinbase flag.

Input length 44 bytes.
- Version at 0 is 1, spend height at 1 is 101.
- Slots at 5 and 19 are (1, 7, 1, 1) and (1, 5, 1, 0).
- Count at 33 is 1, keys at 34 and 35 are 0 and 255.
- Output at 36 is 9223372036854775807 satoshis.

Result status at 0 is 3.
- Slots at 1 and 15 are (1, 7, 1, 1) and (1, 5, 1, 0).
- Undo at 29 and 43 is (0, 0, 0, 0) and (0, 0, 0, 0).
- Fee at 57 is 0 satoshis.

Reference observation `reject CheckTransaction bad-txns-vout-toolarge`.
