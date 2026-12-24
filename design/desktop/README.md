# Whim desktop: screen design

A design prototype of the Windows app, built in React with [Coss UI](NOTICE)
components. It is not the app: the data is made up and nothing talks to the runtime.

| Screen | Image |
|---|---|
| A task, with an approval, the check result and the diff | [light](screens/task.png), [dark](screens/task-dark.png) |
| First run | [setup](screens/setup.png) |

```sh
npm install
npm run dev      # add ?screen=setup or ?theme=dark to the address
```

Design guidance: [product-design-rules](https://github.com/smmd999/product-design-rules).

## What the screens assume that Whim does not do yet

- Saving an API key, in Windows Credential Manager (decided for the app). The CLI reads keys only from environment variables, and stays that way.
- Finding a running local server and listing its models.
- A UI interface to the runtime for streamed events, approvals and cancel (see [the roadmap](../../docs/ROADMAP.md)).
- Listing sessions across projects, and more than one task running at once.
- A "Read only" mode as one setting. The CLI has separate `--exec` and `--write` settings.
