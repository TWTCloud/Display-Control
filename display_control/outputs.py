"""Resolve X11 outputs assigned to the controller dashboard and display agent."""

from __future__ import annotations


def _matches(available: list[str], selector: str) -> list[str]:
    value = selector.casefold()
    exact = [name for name in available if name.casefold() == value]
    if exact:
        return exact
    if value == "internal":
        return [name for name in available
                if name.casefold().startswith(("edp", "lvds", "dsi"))]
    if value == "vga":
        return [name for name in available if name.casefold().startswith("vga")]
    return []


def select_outputs(available: list[str], client_selectors: list[str],
                   dashboard_selector: str = "", allow_missing_clients: bool = False
                   ) -> tuple[list[str], str | None]:
    """Return disjoint agent outputs and one optional dashboard output.

    `internal` and `vga` selectors accept X11 names such as LVDS, eDP-1,
    VGA-0, and VGA1. Exact output names remain supported.
    """
    def resolve(selector: str, allow_missing: bool = False) -> str | None:
        matches = _matches(available, selector)
        if not matches and allow_missing:
            return None
        if len(matches) != 1:
            names = ", ".join(available) or "aucune"
            raise RuntimeError(
                f"Sortie '{selector}' : {len(matches)} correspondance(s) ; sorties X11 : {names}")
        return matches[0]

    dashboard = resolve(dashboard_selector) if dashboard_selector else None
    if dashboard and not client_selectors:
        raise RuntimeError("DISPLAY_OUTPUTS doit sélectionner les sorties agent séparément du dashboard")
    if client_selectors:
        clients = [name for selector in client_selectors
                   if (name := resolve(selector, allow_missing_clients)) is not None]
    else:
        clients = list(available)
    if len(clients) != len(set(clients)):
        raise RuntimeError("DISPLAY_OUTPUTS sélectionne plusieurs fois la même sortie")
    if dashboard and dashboard in clients:
        raise RuntimeError("La sortie du dashboard ne peut pas être une sortie agent")
    if not clients and not dashboard:
        raise RuntimeError("Aucune sortie X11 disponible pour l'agent")
    return clients, dashboard
