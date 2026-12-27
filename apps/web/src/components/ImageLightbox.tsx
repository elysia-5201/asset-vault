import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { dropEscLayer, isTopEscLayer, pushEscLayer } from "../ui-state";
import { useDetailT } from "../i18n/modules/detail";
import { Spinner } from "./ui";

export interface LightboxSlide {
  id: string | number;
  src: string;
  thumbSrc?: string;
  label?: string;
  meta?: string;
}

const LIGHTBOX_ESC_LAYER = "image-lightbox";
const MIN_ZOOM = 0.5;
const MAX_ZOOM = 4;

export function ImageLightbox(props: {
  title: string;
  slides: LightboxSlide[];
  initialIndex?: number;
  loadingMore?: boolean;
  onClose: () => void;
}) {
  const { slides } = props;
  const td = useDetailT();
  const [index, setIndex] = useState(() => Math.min(Math.max(0, props.initialIndex ?? 0), Math.max(0, slides.length - 1)));
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });
  const dragRef = useRef<{ pointerId: number; startX: number; startY: number; originX: number; originY: number } | null>(null);
  const [dragging, setDragging] = useState(false);
  const [failedSrcs, setFailedSrcs] = useState<Record<string, boolean>>({});
  const stageRef = useRef<HTMLDivElement | null>(null);
  const thumbRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const onCloseRef = useRef(props.onClose);
  onCloseRef.current = props.onClose;

  useEffect(() => {
    if (slides.length > 0 && index >= slides.length) setIndex(slides.length - 1);
  }, [index, slides.length]);

  const resetView = useCallback(() => {
    setZoom(1);
    setPan({ x: 0, y: 0 });
  }, []);

  const step = useCallback((delta: number) => {
    if (slides.length < 2) return;
    setIndex((current) => (current + delta + slides.length) % slides.length);
    resetView();
  }, [resetView, slides.length]);

  const adjustZoom = useCallback((next: number) => {
    const clamped = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.round(next * 100) / 100));
    setZoom(clamped);
    if (clamped <= 1) setPan({ x: 0, y: 0 });
  }, []);

  useEffect(() => {
    thumbRefs.current[index]?.scrollIntoView({ inline: "center", block: "nearest", behavior: "smooth" });
  }, [index]);

  useEffect(() => {
    pushEscLayer(LIGHTBOX_ESC_LAYER);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (!isTopEscLayer(LIGHTBOX_ESC_LAYER)) return;
        e.stopImmediatePropagation();
        onCloseRef.current();
        return;
      }
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        e.stopImmediatePropagation();
        step(-1);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        e.stopImmediatePropagation();
        step(1);
      } else if (e.key === "+" || e.key === "=") {
        e.preventDefault();
        setZoom((z) => Math.min(MAX_ZOOM, Math.round((z + 0.25) * 100) / 100));
      } else if (e.key === "-") {
        e.preventDefault();
        setZoom((z) => {
          const next = Math.max(MIN_ZOOM, Math.round((z - 0.25) * 100) / 100);
          if (next <= 1) setPan({ x: 0, y: 0 });
          return next;
        });
      } else if (e.key === "0") {
        e.preventDefault();
        resetView();
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      dropEscLayer(LIGHTBOX_ESC_LAYER);
    };
  }, [resetView, step]);

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const handleWheel = (e: WheelEvent) => {
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.18 : 1 / 1.18;
      setZoom((current) => {
        const clamped = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, Math.round(current * factor * 100) / 100));
        if (clamped <= 1) setPan({ x: 0, y: 0 });
        return clamped;
      });
    };
    el.addEventListener("wheel", handleWheel, { passive: false });
    return () => el.removeEventListener("wheel", handleWheel);
  }, []);

  const current = slides[index] ?? null;
  const primarySrc = current?.src ?? "";
  const fallbackSrc = current?.thumbSrc && current.thumbSrc !== primarySrc ? current.thumbSrc : "";
  const displaySrc = primarySrc && !failedSrcs[primarySrc]
    ? primarySrc
    : (fallbackSrc && !failedSrcs[fallbackSrc] ? fallbackSrc : "");

  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (zoom <= 1 || e.button !== 0) return;
    if ((e.target as HTMLElement | null)?.closest("button")) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = { pointerId: e.pointerId, startX: e.clientX, startY: e.clientY, originX: pan.x, originY: pan.y };
    setDragging(true);
  };

  const onPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== e.pointerId) return;
    setPan({ x: drag.originX + (e.clientX - drag.startX), y: drag.originY + (e.clientY - drag.startY) });
  };

  const onPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (dragRef.current?.pointerId === e.pointerId) {
      dragRef.current = null;
      setDragging(false);
    }
  };

  return (
    <div
      className="backdrop lightbox-backdrop"
      onClick={props.onClose}
    >
      <div
        className="drawer lightbox-shell"
        role="dialog"
        aria-modal="true"
        aria-label={td("lightbox.ariaLabel", { title: props.title })}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="lightbox-bar">
          <div className="lightbox-title" title={props.title}>
            <b>{props.title}</b>
            {slides.length > 0 && <span className="lightbox-count">{index + 1} / {slides.length}</span>}
            {current?.meta && <span className="hint">{current.meta}</span>}
            {props.loadingMore && <Spinner />}
          </div>
          <div className="lightbox-tools">
            <button type="button" className="btn tiny" onClick={() => adjustZoom(zoom - 0.25)} disabled={zoom <= MIN_ZOOM} title={td("lightbox.zoomOut")}>−</button>
            <button type="button" className="btn tiny" onClick={resetView} title={td("lightbox.resetZoom")}>{Math.round(zoom * 100)}%</button>
            <button type="button" className="btn tiny" onClick={() => adjustZoom(zoom + 0.25)} disabled={zoom >= MAX_ZOOM} title={td("lightbox.zoomIn")}>+</button>
            <button type="button" className="btn tiny" data-dialog-close onClick={props.onClose} title={td("lightbox.closeTitle")}>{td("lightbox.close")}</button>
          </div>
        </div>

        <div
          ref={stageRef}
          className={"lightbox-stage" + (zoom > 1 ? " zoomable" : "") + (dragging ? " dragging" : "")}
          onDoubleClick={(e) => {
            if ((e.target as HTMLElement | null)?.closest("button")) return;
            adjustZoom(zoom > 1.05 ? 1 : 2);
          }}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerUp}
        >
          {slides.length > 1 && (
            <button type="button" className="lightbox-nav prev" onClick={() => step(-1)} aria-label={td("lightbox.prevAria")} title={td("lightbox.prevTitle")}>‹</button>
          )}
          {current ? (
            displaySrc ? (
              <img
                key={current.id + ":" + displaySrc}
                src={displaySrc}
                alt={current.label || props.title}
                draggable={false}
                onError={() => setFailedSrcs((prev) => (prev[displaySrc] ? prev : { ...prev, [displaySrc]: true }))}
                style={{ transform: `translate3d(${pan.x}px, ${pan.y}px, 0) scale(${zoom})` }}
              />
            ) : (
              <div className="empty">{td("lightbox.loadFailed")}</div>
            )
          ) : (
            <div className="empty">{td("lightbox.noImages")}</div>
          )}
          {slides.length > 1 && (
            <button type="button" className="lightbox-nav next" onClick={() => step(1)} aria-label={td("lightbox.nextAria")} title={td("lightbox.nextTitle")}>›</button>
          )}
        </div>

        {slides.length > 1 && (
          <div className="lightbox-strip" role="listbox" aria-label={td("lightbox.stripAria")}>
            {slides.map((slide, i) => (
              <button
                key={slide.id}
                ref={(el) => { thumbRefs.current[i] = el; }}
                type="button"
                role="option"
                aria-selected={i === index}
                className={"lightbox-thumb" + (i === index ? " on" : "")}
                onClick={() => { setIndex(i); resetView(); }}
                title={slide.label || td("lightbox.slideN", { n: i + 1 })}
              >
                <img src={slide.thumbSrc ?? slide.src} alt="" loading="lazy" />
              </button>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
