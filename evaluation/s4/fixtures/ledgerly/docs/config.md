# Configuration

| Section | Key | Default | Meaning |
|---|---|---|---|
| storage | path | `data` | Directory of the JSON-lines store |
| storage | fsync | `false` | fsync after every write |
| billing | currency | `USD` | Reporting currency |
| billing | due_days | `30` | Payment terms for new invoices |
| billing | business_days | `false` | Count due days as business days |
| billing | late_fee_percent | `1.5` | Monthly late fee |
| import | batch_size | `500` | Invoices per import batch |
| import | retry_limit | `3` | Retries when the store is busy |
| import | retry_backoff | `2s` | Base delay between retries (`ms`, `s`, `m`, `h`) |
| import | strict | `true` | Abort the import on the first bad invoice |
| reports | default_period | `month` | |
| reports | include_drafts | `false` | Count draft invoices in revenue reports |
