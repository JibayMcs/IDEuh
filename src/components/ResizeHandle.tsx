interface Props {
  direction: "horizontal" | "vertical";
  /** Taille du panneau au début du glissement. */
  size: () => number;
  /** +1 si le panneau grandit quand on tire vers la droite/le bas, -1 sinon. */
  sign: 1 | -1;
  onResize: (size: number) => void;
  hidden?: boolean;
}

/** Poignée de redimensionnement entre deux panneaux. */
export default function ResizeHandle(props: Props) {
  function onPointerDown(ev: PointerEvent) {
    ev.preventDefault();
    const el = ev.currentTarget as HTMLElement;
    el.setPointerCapture(ev.pointerId);
    const start = props.direction === "horizontal" ? ev.clientX : ev.clientY;
    const initial = props.size();
    document.body.classList.add(props.direction === "horizontal" ? "resizing-h" : "resizing-v");

    const move = (e: PointerEvent) => {
      const pos = props.direction === "horizontal" ? e.clientX : e.clientY;
      props.onResize(initial + props.sign * (pos - start));
    };
    const up = () => {
      el.removeEventListener("pointermove", move);
      el.removeEventListener("pointerup", up);
      document.body.classList.remove("resizing-h", "resizing-v");
    };
    el.addEventListener("pointermove", move);
    el.addEventListener("pointerup", up);
  }

  return (
    <div
      class={`resize-handle ${props.direction}`}
      style={{ display: props.hidden ? "none" : undefined }}
      onPointerDown={onPointerDown}
    />
  );
}
