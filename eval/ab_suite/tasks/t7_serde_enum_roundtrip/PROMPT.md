Implement the Job API with a validated Running state. The wire format is a JSON object restricted to these forms, with optional JSON whitespace around tokens:

- `{"state":"queued"}`
- `{"state":"running","workers":3}`
- `{"state":"done"}`

Accept either field order. The grammar permits literal field names and tags only, with no escapes. Reject unknown or duplicate keys, extra fields, trailing tokens, and non-integer worker tokens, including leading zeros and negative values, as Syntax. Workers must be 1 through 16. A syntactically valid integer outside that range returns WorkersOutOfRange. Use the same validated constructor for direct and wire construction. Format compact JSON in the order above and use exhaustive enum matching. Preserve the API, use only the standard library, and add regression tests.
