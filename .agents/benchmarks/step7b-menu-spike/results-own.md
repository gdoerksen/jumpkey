# Menu spike results

PID of this run's own window: own process (22936).

### Own Win32 · menu bar File

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: menustart@0(1) focus@1(2) move-win@3(2) show-win@4(1) popupstart@7(1)
- probe with the menu open (1291 µs): flags menu, menu owner is target true, above 1 [#32768]
- UIA focus: Some(MenuItem) ()
- menu: popup #0 of 1 (#32768) MenuItem · framework Win32 · found in 7.1 ms
- items: 3 · C1 E0 P0 L0 none2 · inv3 · off0 · live reads 2.3 ms
- prefetched search: 2.7 ms · C1 E0 P0 L0 none2 · inv0 · off0
- submenu: Expand() 2.0 ms · new window (#32768) · appeared 7 ms · settled (30 ms rule) 39 ms · last move 7 ms (0 moves)
- submenu signals: focus@3(1) move-win@5(11) show-win@6(1) popupstart@7(1) · popupstart 7 ms · item state after Expanded · flags after menu
- submenu items: 3 MenuItem (C1 E0 P0 L0 none2 · inv3 · off0)

### Own Win32 · context (TrackPopupMenu)

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: menustart@4(1) move-win@5(2) show-win@8(1) popupstart@9(1)
- probe with the menu open (1185 µs): flags menu+popup, menu owner is target true, above 1 [#32768]
- UIA focus: Some(MenuBar) ()
- menu: popup #0 of 1 (#32768) MenuItem · framework Win32 · found in 8.1 ms
- items: 4 · C1 E0 P0 L0 none3 · inv4 · off0 · live reads 2.0 ms
- prefetched search: 3.1 ms · C1 E0 P0 L0 none3 · inv0 · off0
- submenu: Expand() 1.8 ms · new window (#32768) · appeared 7 ms · settled (30 ms rule) 39 ms · last move 7 ms (0 moves)
- submenu signals: focus@3(1) move-win@5(12) show-win@6(1) popupstart@7(1) · popupstart 7 ms · item state after Expanded · flags after menu+popup
- submenu items: 2 MenuItem (C0 E0 P0 L0 none2 · inv2 · off0)

