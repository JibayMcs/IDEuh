import { createEffect } from "solid-js";

/** Une valeur par ligne, lignes vides ignorées. */
export const toLines = (v: string) =>
  v
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/**
 * Zone de texte éditée ligne à ligne. Le texte n'est réécrit que s'il diffère vraiment de ce
 * qui est tapé, sinon la ligne vide qu'on vient d'ouvrir disparaîtrait.
 */
export default function LinesInput(props: {
  value: string;
  parse: (text: string) => unknown;
  same: (text: string) => boolean;
  onChange: (text: string) => void;
  rows?: number;
  placeholder?: string;
  disabled?: boolean;
}) {
  let el!: HTMLTextAreaElement;
  createEffect(() => {
    const v = props.value;
    if (!props.same(el.value)) el.value = v;
  });
  return (
    <textarea
      ref={el}
      class="graph-form-lines"
      rows={props.rows ?? 3}
      placeholder={props.placeholder}
      disabled={props.disabled}
      onInput={(e) => props.onChange(e.currentTarget.value)}
    />
  );
}
