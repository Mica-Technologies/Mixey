// Mixey's Material theme. Follows the Mica Technologies design guidelines (Roboto, 8 px
// spacing, 4/16 px corners, outlined surfaces, rounded icons, light and dark as equals) with
// Mixey's own violet-to-teal palette.
import { createTheme } from "@mui/material/styles";

export const theme = createTheme({
  cssVariables: { colorSchemeSelector: "class" },
  colorSchemes: {
    light: {
      palette: {
        primary: { main: "#5B3DF5" },
        secondary: { main: "#0F9C8E" },
        background: { default: "#F4F3FA", paper: "#FFFFFF" },
      },
    },
    dark: {
      palette: {
        primary: { main: "#9C8BFF" },
        secondary: { main: "#3DD6C4" },
        background: { default: "#0E0D14", paper: "#17161F" },
      },
    },
  },
  shape: { borderRadius: 4 },
  typography: {
    fontFamily: "Roboto, system-ui, sans-serif",
    button: { textTransform: "none", fontWeight: 500 },
  },
  components: {
    MuiCard: { defaultProps: { variant: "outlined" } },
    MuiPaper: { defaultProps: { elevation: 0 } },
    MuiButton: { defaultProps: { disableElevation: true } },
  },
});
