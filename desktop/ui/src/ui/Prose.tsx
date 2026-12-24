// Model output is untrusted, so it is only ever rendered as text. This handles
// the two bits of Markdown that matter here: fenced blocks and `inline code`.
export function Prose({ text }: { text: string }) {
  return (
    <div className="flex flex-col gap-2 select-text">
      {text.split(/^```.*$/m).map((part, i) =>
        i % 2 ? (
          <pre key={i} className="overflow-x-auto rounded-lg bg-muted px-3 py-2 font-mono text-[12.5px] leading-5">
            <code>{part.replace(/^\n|\n$/g, "")}</code>
          </pre>
        ) : part.trim() ? (
          <p key={i} className="whitespace-pre-wrap">
            {part.trim().split(/(`[^`\n]+`)/).map((bit, j) =>
              j % 2 ? (
                <code key={j} className="rounded bg-muted px-1 py-0.5 font-mono text-[12.5px]">{bit.slice(1, -1)}</code>
              ) : (
                bit
              ),
            )}
          </p>
        ) : null,
      )}
    </div>
  );
}
