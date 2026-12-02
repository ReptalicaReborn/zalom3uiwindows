/**
 * Fullscreen media lightbox for inspecting photos, GIFs, and videos with zoom & download.
 */
import { useEffect, useState } from "preact/hooks";
import { Icon } from "../components/Icons";

export interface LightboxItem {
  url: string;
  kind: "photo" | "video" | "gif";
  title?: string;
}

export function MediaLightbox({
  item,
  onClose,
}: {
  item: LightboxItem;
  onClose: () => void;
}) {
  const [zoom, setZoom] = useState(1);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
      if (e.key === "+" || e.key === "=") setZoom((z) => Math.min(3, +(z + 0.25).toFixed(2)));
      if (e.key === "-") setZoom((z) => Math.max(0.5, +(z - 0.25).toFixed(2)));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  return (
    <div
      class="m3-backdrop"
      style={{ background: "rgba(0,0,0,0.88)", zIndex: 1150, flexDirection: "column", padding: 0 }}
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        style={{
          width: "100%",
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          padding: "12px 20px",
          color: "#fff",
        }}
      >
        <span class="t-title-md" style={{ color: "#fff" }}>
          {item.title || (item.kind === "video" ? "Video" : "Photo")}
        </span>
        <div style={{ display: "flex", gap: "8px", alignItems: "center" }}>
          {item.kind !== "video" && (
            <>
              <button
                type="button"
                class="m3-btn m3-btn-tonal"
                style={{ padding: "6px 12px" }}
                onClick={() => setZoom((z) => Math.max(0.5, +(z - 0.25).toFixed(2)))}
              >
                −
              </button>
              <span class="t-label-md" style={{ color: "#fff", minWidth: "42px", textAlign: "center" }}>
                {Math.round(zoom * 100)}%
              </span>
              <button
                type="button"
                class="m3-btn m3-btn-tonal"
                style={{ padding: "6px 12px" }}
                onClick={() => setZoom((z) => Math.min(3, +(z + 0.25).toFixed(2)))}
              >
                +
              </button>
            </>
          )}
          <a
            href={item.url}
            download={item.title || "media"}
            target="_blank"
            rel="noreferrer"
            class="m3-icon-btn"
            style={{ color: "#fff" }}
            title="Open / Download"
          >
            <Icon name="download" size={20} color="#fff" />
          </a>
          <button
            type="button"
            class="m3-icon-btn"
            style={{ color: "#fff" }}
            aria-label="Close lightbox"
            onClick={onClose}
          >
            <Icon name="close" size={22} color="#fff" />
          </button>
        </div>
      </div>

      <div
        style={{
          flex: 1,
          width: "100%",
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          overflow: "auto",
          padding: "20px",
        }}
        onClick={(e) => {
          if (e.target === e.currentTarget) onClose();
        }}
      >
        {item.kind === "video" ? (
          <video
            src={item.url}
            controls
            autoPlay
            style={{ maxWidth: "92vw", maxHeight: "82vh", borderRadius: "16px" }}
          />
        ) : (
          <img
            src={item.url}
            alt={item.title || ""}
            style={{
              maxWidth: "92vw",
              maxHeight: "82vh",
              borderRadius: "12px",
              transform: `scale(${zoom})`,
              transition: "transform 160ms ease",
            }}
          />
        )}
      </div>
    </div>
  );
}
