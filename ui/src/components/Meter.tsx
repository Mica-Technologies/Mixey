import Box from "@mui/material/Box";
import { meterLevel } from "../api";

/** A vertical level meter: -60..0 dBFS, green to amber to red at fixed heights. */
export default function Meter({ peak, label }: { peak: number; label: string }) {
  const level = meterLevel(peak);
  return (
    <Box
      role="meter"
      aria-label={label}
      aria-valuemin={-60}
      aria-valuemax={0}
      aria-valuenow={peak > 0 ? Math.max(-60, Math.round(20 * Math.log10(peak))) : -60}
      sx={{
        position: "relative",
        width: 8,
        height: "100%",
        borderRadius: 1,
        overflow: "hidden",
        // The full scale is always drawn; the unlit part is covered from the top.
        background: "linear-gradient(to top, #2EB872 0%, #2EB872 70%, #F5B700 85%, #E5484D 100%)",
      }}
    >
      <Box
        sx={{
          position: "absolute",
          left: 0,
          right: 0,
          top: 0,
          height: `${(1 - level) * 100}%`,
          bgcolor: "background.paper",
          opacity: 0.85,
          transition: "height 100ms linear",
        }}
      />
    </Box>
  );
}
