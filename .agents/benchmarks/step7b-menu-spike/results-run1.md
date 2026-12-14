# Menu spike results

PID of this run's own window: own process (21252).

### Vivaldi · main menu

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: move-win@25(2) show-win@26(2) menustart@29(1) popupstart@29(1)
- probe with the menu open (805 µs): flags -, menu owner is target false, above 2 [Chrome_WidgetWin_2, SysShadow]
- UIA focus: Some(Document) (Chrome)
- menu: popup #0 of 2 (Chrome_WidgetWin_2) MenuItem · framework Win32 · found in 7.6 ms
- items: 9 · C7 E0 P0 L0 none2 · inv2 · off0 · live reads 2.2 ms
- prefetched search: 4.9 ms · C7 E0 P0 L0 none2 · inv0 · off0
- submenu: Expand() 9.3 ms · new window (Chrome_WidgetWin_2) · appeared 9 ms · settled (30 ms rule) 41 ms · last move 9 ms (0 moves)
- submenu signals: focus@1(1) move-win@3(2) show-win@5(2) popupstart@8(1) state@9(1) · popupstart 8 ms · item state after Expanded · flags after -
- submenu items: 14 MenuItem (C1 E0 P0 L0 none13 · inv13 · off0)

### Vivaldi · page context

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: focus@30(1) move-win@276(2) show-win@279(1) menustart@280(1) popupstart@280(1)
- probe with the menu open (1425 µs): flags -, menu owner is target false, above 1 [Chrome_WidgetWin_1]
- UIA focus: Some(Document) (Chrome)
- menu: popup #0 of 1 (Chrome_WidgetWin_1) MenuItem · framework Win32 · found in 8.9 ms
- items: 9 · C2 E0 P0 L0 none7 · inv7 · off0 · live reads 1.7 ms
- prefetched search: 4.7 ms · C2 E0 P0 L0 none7 · inv0 · off0
- submenu: Expand() 7.0 ms · new window (Chrome_WidgetWin_1) · appeared 7 ms · settled (30 ms rule) 39 ms · last move 7 ms (0 moves)
- submenu signals: focus@1(1) move-win@3(2) show-win@5(1) popupstart@6(1) state@6(1) · popupstart 6 ms · item state after Expanded · flags after -
- submenu items: 2 MenuItem (C0 E0 P0 L0 none2 · inv2 · off0)

### Vivaldi · tab context

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: show-obj@15(1) state@15(5) move-win@141(2) show-win@143(1) menustart@144(1) popupstart@144(1)
- probe with the menu open (549 µs): flags -, menu owner is target false, above 1 [Chrome_WidgetWin_1]
- UIA focus: Some(Document) (Chrome)
- menu: popup #0 of 1 (Chrome_WidgetWin_1) MenuItem · framework Win32 · found in 16.1 ms
- items: 12 · C5 E0 P0 L0 none7 · inv7 · off0 · live reads 4.1 ms
- prefetched search: 5.9 ms · C5 E0 P0 L0 none7 · inv0 · off0
- submenu: Expand() 6.5 ms · new window (Chrome_WidgetWin_1) · appeared 7 ms · settled (30 ms rule) 38 ms · last move 7 ms (0 moves)
- submenu signals: focus@1(1) move-win@3(2) show-win@5(1) popupstart@6(1) state@6(1) · popupstart 6 ms · item state after Expanded · flags after -
- submenu items: 4 MenuItem (C0 E0 P0 L0 none4 · inv4 · off0)

### Vivaldi · <select>

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: focus@24(2) move-win@196(7) show-win@199(2) state@203(5)
- probe with the menu open (1230 µs): flags -, menu owner is target false, above 1 [Chrome_WidgetWin_1]
- UIA focus: Some(ListItem) (Chrome)
- menu: NOT FOUND by UIA

### Vivaldi · address suggestions

- probe before opening: flags -, above 0 [-]
- not detected as open after 1 way(s); looking anyway. Events: state@16(9) show-obj@25(2) focus@27(1)
- probe with the menu open (650 µs): flags -, menu owner is target false, above 0 [-]
- UIA focus: Some(Edit) (Chrome)
- menu: NOT FOUND by UIA

### VS Code · menu bar File

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: focus@87(1) show-obj@87(1) state@87(2)
- probe with the menu open (984 µs): flags -, menu owner is target false, above 0 [-]
- UIA focus: Some(MenuItem) (Chrome)
- menu: focus → Menu ancestor (up 1) MenuItem · framework Chrome · found in 9.4 ms
- items: 20 · C4 E0 P0 L0 none16 · inv16 · off19 · live reads 6.5 ms
- prefetched search: 3.3 ms · C4 E0 P0 L0 none16 · inv0 · off0
- submenu: no visible Collapsed item to expand

### VS Code · editor context

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: focus@35(1)
- probe with the menu open (219 µs): flags -, menu owner is target false, above 0 [-]
- UIA focus: Some(Menu) (Chrome)
- menu: focus → Menu ancestor (up 0) MenuItem · framework Chrome · found in 1.5 ms
- items: 11 · C0 E0 P0 L0 none11 · inv11 · off0 · live reads 2.1 ms
- prefetched search: 1.7 ms · C0 E0 P0 L0 none11 · inv0 · off0
- submenu: no visible Collapsed item to expand

### Windows Terminal · new-tab dropdown

- probe before opening: flags -, above 0 [-]
- not detected as open after 1 way(s); looking anyway. Events: none
- probe with the menu open (796 µs): flags -, menu owner is target false, above 0 [-]
- UIA focus: Some(Edit) (Chrome)
- menu: NOT FOUND by UIA

### Windows Terminal · tab context

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: focus@139(4) popupstart@143(1) show-win@145(1) move-win@157(1) show-obj@161(29)
- probe with the menu open (352 µs): flags -, menu owner is target false, above 1 [Xaml_WindowedPopupClass]
- UIA focus: Some(MenuItem) (XAML)
- menu: popup #0 of 1 (Xaml_WindowedPopupClass) MenuItem · framework XAML · found in 7.5 ms
- items: 9 · C2 E0 P0 L0 none7 · inv7 · off0 · live reads 3.0 ms
- prefetched search: 4.2 ms · C2 E0 P0 L0 none7 · inv0 · off0
- submenu: Expand() 6.2 ms · new window (Xaml_WindowedPopupClass) · appeared 11 ms · settled (30 ms rule) 42 ms · last move 11 ms (0 moves)
- submenu signals: focus@1(3) show-win@4(1) state@6(1) move-win@11(1) show-obj@13(9) · popupstart - ms · item state after Expanded · flags after -
- submenu items: 3 MenuItem (C0 E0 P0 L0 none3 · inv3 · off0)

### Explorer · background context (Win11)

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: move-win@131(15) show-win@132(3) focus@413(2)
- probe with the menu open (991 µs): flags -, menu owner is target false, above 2 [Microsoft.UI.Content.PopupWindowSiteBridge×2]
- UIA focus: Some(MenuItem) (XAML)
- menu: popup #0 of 2 (Microsoft.UI.Content.PopupWindowSiteBridge) MenuItem · framework Win32 · found in 14.7 ms
- items: 8 · C4 E0 P0 L0 none4 · inv8 · off0 · live reads 2.8 ms
- prefetched search: 6.4 ms · C4 E0 P0 L0 none4 · inv0 · off0
- submenu: Expand() 9.3 ms · new window (Microsoft.UI.Content.PopupWindowSiteBridge) · appeared 20 ms · settled (30 ms rule) 51 ms · last move 20 ms (0 moves)
- submenu signals: move-win@5(3) show-win@8(1) · popupstart - ms · item state after Expanded · flags after -
- submenu items: 8 MenuItem (C0 E0 P0 L0 none8 · inv7 · off0)

### Explorer · background context (classic, Shift)

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: menustart@524(1) move-win@527(3) show-win@528(2) popupstart@531(1)
- probe with the menu open (834 µs): flags menu+popup, menu owner is target true, above 2 [#32768, SysShadow]
- UIA focus: Some(Pane) (DirectUI)
- menu: popup #0 of 2 (#32768) MenuItem · framework Win32 · found in 7.6 ms
- items: 23 · C5 E0 P0 L0 none18 · inv23 · off0 · live reads 9.7 ms
- prefetched search: 6.9 ms · C5 E0 P0 L0 none18 · inv0 · off0
- submenu: Expand() 2.1 ms · new window (#32768) · appeared 10 ms · settled (30 ms rule) 42 ms · last move 10 ms (0 moves)
- submenu signals: focus@4(1) move-win@6(12) show-win@10(1) popupstart@11(1) · popupstart 11 ms · item state after Expanded · flags after menu+popup
- submenu items: 8 MenuItem (C0 E0 P0 L0 none8 · inv8 · off0)

### Own Win32 · menu bar File

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: menustart@0(1) focus@1(2) move-win@2(2) show-win@4(1) popupstart@6(1)
- probe with the menu open (548 µs): flags menu, menu owner is target true, above 1 [#32768]
- UIA focus: Some(MenuItem) ()
- menu: popup #0 of 1 (#32768) MenuItem · framework Win32 · found in 4.5 ms
- items: 3 · C1 E0 P0 L0 none2 · inv3 · off0 · live reads 2.0 ms
- prefetched search: 3.5 ms · C1 E0 P0 L0 none2 · inv0 · off0
- submenu: Expand() 2.4 ms · new window (#32768) · appeared 7 ms · settled (30 ms rule) 38 ms · last move 7 ms (0 moves)
- submenu signals: focus@3(1) move-win@5(12) popupstart@6(1) show-win@6(1) · popupstart 6 ms · item state after Expanded · flags after menu
- submenu items: 3 MenuItem (C1 E0 P0 L0 none2 · inv3 · off0)

### Own Win32 · context (TrackPopupMenu)

- probe before opening: flags -, above 0 [-]
- opened (way 1), events from the open key: menustart@4(1) move-win@6(2) show-win@9(1) popupstart@12(1)
- probe with the menu open (1011 µs): flags menu+popup, menu owner is target true, above 1 [#32768]
- UIA focus: Some(MenuBar) ()
- menu: popup #0 of 1 (#32768) MenuItem · framework Win32 · found in 6.3 ms
- items: 4 · C1 E0 P0 L0 none3 · inv4 · off0 · live reads 1.8 ms
- prefetched search: 2.4 ms · C1 E0 P0 L0 none3 · inv0 · off0
- submenu: Expand() 2.2 ms · new window (#32768) · appeared 7 ms · settled (30 ms rule) 39 ms · last move 7 ms (0 moves)
- submenu signals: focus@3(1) move-win@5(12) popupstart@7(1) show-win@7(1) · popupstart 7 ms · item state after Expanded · flags after menu+popup
- submenu items: 2 MenuItem (C0 E0 P0 L0 none2 · inv2 · off0)

