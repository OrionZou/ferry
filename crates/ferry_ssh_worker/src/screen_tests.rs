use super::*;

fn text(screen: &Screen, row: usize) -> String {
    (0..screen.cols())
        .map(|col| screen.cell(row, col).unwrap().ch)
        .filter(|ch| *ch != '\0')
        .collect::<String>()
        .trim_end()
        .to_owned()
}

#[test]
fn is_unsure_until_the_screen_is_cleared() {
    let mut screen = Screen::new(10, 3);
    assert!(!screen.is_sure());
    screen.feed(b"\x1b[2J");
    assert!(screen.is_sure());
    screen.resize(20, 3);
    assert!(!screen.is_sure());
    screen.feed(b"\x1b[H\x1b[J");
    assert!(screen.is_sure());
}

#[test]
fn prints_wraps_and_scrolls() {
    let mut screen = Screen::new(5, 2);
    screen.feed(b"\x1b[2Jabcde");
    assert_eq!(screen.cursor(), (0, 4));
    assert!(!screen.is_plain(), "a wrap is pending");
    screen.feed(b"fg");
    assert_eq!(text(&screen, 0), "abcde");
    assert_eq!(text(&screen, 1), "fg");
    screen.feed(b"\r\nxy");
    assert_eq!(text(&screen, 0), "fg");
    assert_eq!(text(&screen, 1), "xy");
}

#[test]
fn moves_and_erases() {
    let mut screen = Screen::new(10, 3);
    screen.feed(b"\x1b[2J\x1b[2;3Hhello\x1b[2;5H\x1b[K");
    assert_eq!(text(&screen, 1), "  he");
    screen.feed(b"\x1b[1;1Habc\x1b[1;2H\x1b[P");
    assert_eq!(text(&screen, 0), "ac");
    screen.feed(b"\x1b[@X");
    assert_eq!(text(&screen, 0), "aXc");
    screen.feed(b"\x1b7\x1b[3;1Hlow\x1b8");
    assert_eq!(screen.cursor(), (0, 2));
    assert_eq!(text(&screen, 2), "low");
}

#[test]
fn keeps_attributes_and_writes_them_back() {
    let mut screen = Screen::new(10, 2);
    screen.feed(b"\x1b[2J\x1b[1;31;48;5;200mR\x1b[0m.");
    let cell = screen.cell(0, 0).unwrap();
    assert!(cell.attrs.bold);
    assert_eq!(cell.attrs.fg, Color::Indexed(1));
    assert_eq!(cell.attrs.bg, Color::Indexed(200));
    assert_eq!(cell.attrs.sgr(), "\x1b[0;1;31;48;5;200m");
    assert_eq!(screen.cell(0, 1).unwrap().attrs, Attrs::default());

    screen.feed(b"\x1b[38:2::1:2:3m\x1b[4:3mx");
    let cell = screen.cell(0, 2).unwrap();
    assert_eq!(cell.attrs.fg, Color::Rgb(1, 2, 3));
    assert_eq!(cell.attrs.underline, 3);
}

#[test]
fn alternate_screen_comes_back() {
    let mut screen = Screen::new(10, 2);
    screen.feed(b"\x1b[2Jmain\x1b[?1049h");
    assert!(screen.is_sure());
    assert_eq!(text(&screen, 0), "");
    screen.feed(b"alt");
    screen.feed(b"\x1b[?1049l");
    assert_eq!(text(&screen, 0), "main");
    assert_eq!(screen.cursor(), (0, 4));
}

#[test]
fn wide_characters_take_two_columns() {
    let mut screen = Screen::new(4, 2);
    screen.feed("\x1b[2J中a".as_bytes());
    assert_eq!(screen.cell(0, 0).unwrap().ch, '中');
    assert_eq!(screen.cell(0, 1).unwrap().ch, '\0');
    assert_eq!(screen.cursor(), (0, 3));
    screen.feed("文".as_bytes());
    assert_eq!(screen.cell(1, 0).unwrap().ch, '文');
}

#[test]
fn line_drawing_is_not_plain() {
    let mut screen = Screen::new(4, 2);
    screen.feed(b"\x1b[2J\x1b(0q\x1b(B");
    assert_eq!(screen.cell(0, 0).unwrap().ch, '─');
    assert!(screen.is_plain());
    screen.feed(b"\x1b(0");
    assert!(!screen.is_plain());
}
