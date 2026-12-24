"use client";

import { useState, type ReactNode } from "react";

import { Button } from "@/components/ui/button";
import { ChoiceCard } from "@/components/ui/choice-card";
import { SearchField } from "@/components/ui/resource-list";
import { WHO_LIMIT, shownWho, type WhoOption } from "@/lib/who-options";

/** Choose one agent or team: cards for a short list, with search once it is long. */
export function WhoPicker({
  label,
  plural,
  options,
  value,
  onChange,
  note,
}: {
  /** "Agent" or "Agent team". */
  label: string;
  plural: string;
  options: (WhoOption & { trailing?: ReactNode })[];
  value: string;
  onChange: (id: string) => void;
  /** Said below the choices: that they are not all of them. */
  note?: string | null;
}) {
  const [search, setSearch] = useState("");
  const [all, setAll] = useState(false);
  const { shown, folded, matches } = shownWho(options, { search, chosen: value, all });

  return (
    <div className="space-y-3">
      {options.length > WHO_LIMIT ? (
        <SearchField value={search} onChange={setSearch} placeholder={`Search ${plural}`} label={`Search ${plural}`} />
      ) : null}
      {shown.length ? (
        <div role="radiogroup" aria-label={label} className="choice-grid">
          {shown.map((option) => (
            <ChoiceCard
              key={option.id}
              selected={value === option.id}
              onSelect={() => onChange(option.id)}
              title={option.name}
              description={
                option.about ? (
                  <>
                    <span className="block truncate text-foreground" title={option.about}>
                      {option.about}
                    </span>
                    {option.detail}
                  </>
                ) : (
                  option.detail
                )
              }
              trailing={option.trailing}
              disabled={option.locked}
            />
          ))}
        </div>
      ) : null}
      <p className="sr-only" role="status">
        {search.trim() ? `${matches} of ${options.length} ${plural} match` : ""}
      </p>
      {search.trim() && !matches ? (
        <p className="text-[13px] text-muted-foreground">No {plural} match “{search}”.</p>
      ) : null}
      {folded > 0 ? (
        <Button type="button" size="sm" variant="ghost" onClick={() => setAll(true)}>
          Show {folded} more
        </Button>
      ) : all && matches > WHO_LIMIT ? (
        <Button type="button" size="sm" variant="ghost" onClick={() => setAll(false)}>
          Show fewer
        </Button>
      ) : null}
      {note ? <p className="text-[13px] text-muted-foreground">{note}</p> : null}
    </div>
  );
}
