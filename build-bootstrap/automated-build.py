#!/usr/bin/env python3
"""Run the guide's shell steps, skipping blocks marked for manual execution."""

from __future__ import annotations

import argparse
import os

import fcntl
import pty
import re
import shutil
import shlex
import select
import struct
import subprocess
import sys
import termios
import tempfile
import time
import errno
import codecs
import signal
from array import array
from collections import deque
from pathlib import Path


class CursesUiError(RuntimeError):
    pass


SCRIPT_DIR = Path(__file__).resolve().parent
DEFAULT_REPO = SCRIPT_DIR.parent
SECTION_HEADER_RE = re.compile(
    r"^(#{2,4})\s+(?P<number>\d+(?:\.\d+)*)(?:\.)?\s+(?P<title>.+?)\s*#*\s*$"
)
SECTION_NUMBER_RE = re.compile(r"\d+(?:\.\d+)*")
AUTOMATED_DONTRUN_MARKER = "#[AUTOMATED_DONTRUN]"
MAGNUM_TARGET = "x86_64-unknown-freebsd"


def ask_path(label: str, default: Path) -> Path:
    answer = input(f"{label} [{default}]: ").strip()
    return Path(answer).expanduser().resolve() if answer else default.resolve()


def _environment_setup(commands: str) -> str:
    """Keep persistent exports and the shared build argument variables."""
    lines = commands.splitlines()
    kept: list[str] = []
    i = 0
    heredoc_end: str | None = None
    while i < len(lines):
        line = lines[i]
        if heredoc_end is not None:
            terminator = line.lstrip("\t") if heredoc_end.startswith("-") else line
            expected = heredoc_end[1:] if heredoc_end.startswith("-") else heredoc_end
            if terminator == expected:
                heredoc_end = None
            i += 1
            continue

        heredocs = re.findall(
            r"<<(-?)\s*(['\"]?)([A-Za-z_][A-Za-z0-9_]*)\2", line
        )
        if heredocs:
            strip_tabs, _, delimiter = heredocs[-1]
            heredoc_end = f"-{delimiter}" if strip_tabs else delimiter

        stripped = line.strip()
        is_export = bool(re.match(r"^export\s+[A-Za-z_][A-Za-z0-9_]*(?:=|\s|$)", stripped))
        is_unset = bool(re.match(r"^unset\s+[A-Za-z_][A-Za-z0-9_]*(?:\s|$)", stripped))
        is_build_args = bool(re.match(r"^(?:CLANG_ARGS|CROSS_ARGS)=", stripped))
        if not (is_export or is_unset or is_build_args):
            i += 1
            continue

        assignment = [line]
        quote_count = line.count('"') - line.count('\\"')
        continued = line.rstrip().endswith("\\")
        i += 1
        while (quote_count % 2 or continued) and i < len(lines):
            assignment.append(lines[i])
            quote_count += lines[i].count('"') - lines[i].count('\\"')
            continued = lines[i].rstrip().endswith("\\")
            i += 1
        kept.extend(assignment)
    return "\n".join(kept).strip()


def shell_blocks_from_section(
    guide: str, continue_section: str | None = None
) -> list[tuple[int, str, tuple[str, ...]]]:
    if continue_section is not None and not SECTION_NUMBER_RE.fullmatch(continue_section):
        raise ValueError(f"Invalid section number: {continue_section!r}")

    section_lines: dict[str, int] = {}
    for line_number, line in enumerate(guide.splitlines(), start=1):
        heading = SECTION_HEADER_RE.match(line)
        if not heading:
            continue
        number = heading.group("number").rstrip(".")
        section_lines[number] = line_number

    if continue_section is not None and continue_section not in section_lines:
        raise ValueError(f"Could not find guide section {continue_section}.")

    target_line = section_lines[continue_section] if continue_section is not None else 0
    blocks: list[tuple[int, str, tuple[str, ...], str]] = []
    heading_path: dict[int, tuple[str, str]] = {}
    inside_fence = False
    collect = False
    block_line = 0
    block_stage: tuple[str, ...] = ()
    block: list[str] = []

    for line_number, line in enumerate(guide.splitlines(), start=1):
        if not inside_fence:
            heading = SECTION_HEADER_RE.match(line)
            if heading:
                level = len(heading.group(1))
                number = heading.group("number").rstrip(".")
                title = heading.group("title").replace("`", "").strip()
                heading_path = {n: value for n, value in heading_path.items() if n < level}
                heading_path[level] = (number, title)

        fence = re.match(r"^\s*```(.*)$", line)
        if not fence:
            if inside_fence and collect:
                block.append(line)
            continue

        if not inside_fence:
            inside_fence = True
            block_line = line_number
            language = fence.group(1).strip().lower()
            collect = language in {"bash", "sh", "shell"}
            block_stage = tuple(
                f"{number}. {title}" for _, (number, title) in sorted(heading_path.items())
            )
            block_section = heading_path[max(heading_path)][0] if heading_path else ""
            block = []
        else:
            if collect:
                commands = "\n".join(block)
                first_content = next(
                    (line.strip() for line in commands.splitlines() if line.strip()), ""
                )
                if first_content != AUTOMATED_DONTRUN_MARKER:
                    blocks.append((block_line, commands, block_stage, block_section))
            inside_fence = False
            collect = False
            block = []

    if inside_fence:
        raise ValueError("Found an unterminated fenced block in README.md.")
    selected: list[tuple[int, str, tuple[str, ...]]] = []
    for source_line, commands, stage, _ in blocks:
        if continue_section is None or source_line >= target_line:
            selected.append((source_line, commands, stage))
            continue
        environment = _environment_setup(commands)
        if environment:
            selected.append((source_line, environment, ("Restoring environment",)))
    if not selected:
        if continue_section is None:
            raise ValueError("No runnable shell command blocks were found in the guide.")
        raise ValueError(f"No shell commands found from section {continue_section} onward.")
    return selected


def generate_script(blocks: list[tuple[int, str, tuple[str, ...]]]) -> str:
    parts = [
        "#!/bin/bash",
        "set -e",
        "set -o pipefail",
        'cd "$MAGNUM_REPO"',
        "",
    ]
    for source_line, commands, stage in blocks:
        stage_value = " | ".join(stage) or "Preparing bootstrap"
        parts.append(f"# Commands extracted from README.md line {source_line}")
        parts.append(
            f"printf '%s\\n' {shlex.quote(stage_value)} > \"$MAGNUM_BUILD_STATUS_FILE\""
        )
        parts.extend((commands, ""))
    return "\n".join(parts)


def elapsed_text(started: float) -> str:
    elapsed = int(time.monotonic() - started)
    hours, remainder = divmod(elapsed, 3600)
    minutes, seconds = divmod(remainder, 60)

    if hours == 0:
        return f"{minutes:02}:{seconds:02}"

    return f"{hours}:{minutes:02}:{seconds:02}"


def terminal_can_show_status() -> bool:
    try:
        import curses as curses_mod
    except ImportError:
        return False
    
    if not sys.stdin.isatty() or not sys.stdout.isatty():
        return False
    
    if os.environ.get("TERM", "") in {"", "dumb", "cons25"}:
        return False
    
    try:
        size = os.get_terminal_size(sys.stdout.fileno())
    except OSError:
        return False
    
    try:
        curses_mod.setupterm(term=os.environ.get("TERM"), fd=sys.stdout.fileno())
    except curses_mod.error:
        return False
    
    return size.lines >= 10 and size.columns >= 40


class LogBuffer:
    """Keep the PTY output in a pane without letting child cursor moves touch the footer."""

    MAX_LINES = 2000
    MAX_CHARS = 512 * 1024
    MAX_LINE_CHARS = 4096

    def __init__(self) -> None:
        self.lines: deque[tuple[str, array]] = deque()
        self.stored_chars = 0
        self.current: list[str] = []
        self.current_styles = array("I")
        self.column = 0
        self.escape = "text"
        self.csi_buffer = ""
        self.decoder = codecs.getincrementaldecoder("utf-8")("replace")
        self.foreground = 256
        self.background = 256
        self.bold = False
        self.dim = False
        self.underline = False
        self.reverse = False

    def _style(self) -> int:
        flags = (
            int(self.bold)
            | (int(self.dim) << 1)
            | (int(self.underline) << 2)
            | (int(self.reverse) << 3)
        )
        return self.foreground | (self.background << 9) | (flags << 18)

    @staticmethod
    def _rgb_to_xterm(red: int, green: int, blue: int) -> int:
        def cube(value: int) -> int:
            if value < 48:
                return 0
            if value < 115:
                return 1
            return min(5, (value - 35) // 40)

        return 16 + 36 * cube(red) + 6 * cube(green) + cube(blue)

    def _apply_sgr(self, sequence: str) -> None:
        try:
            codes = [int(value) if value else 0 for value in sequence.split(";")]
        except ValueError:
            return

        index = 0
        while index < len(codes):
            code = codes[index]
            if code == 0:
                self.foreground = self.background = 256
                self.bold = self.dim = self.underline = self.reverse = False
            elif code == 1:
                self.bold = True
            elif code == 2:
                self.dim = True
            elif code == 4:
                self.underline = True
            elif code == 7:
                self.reverse = True
            elif code in (22, 24, 27):
                if code == 22:
                    self.bold = self.dim = False
                elif code == 24:
                    self.underline = False
                else:
                    self.reverse = False
            elif 30 <= code <= 37:
                self.foreground = code - 30
            elif 90 <= code <= 97:
                self.foreground = code - 90 + 8
            elif code == 39:
                self.foreground = 256
            elif 40 <= code <= 47:
                self.background = code - 40
            elif 100 <= code <= 107:
                self.background = code - 100 + 8
            elif code == 49:
                self.background = 256
            elif code in (38, 48) and index + 1 < len(codes):
                target = "foreground" if code == 38 else "background"
                mode = codes[index + 1]
                if mode == 5 and index + 2 < len(codes):
                    setattr(self, target, max(0, min(255, codes[index + 2])))
                    index += 2
                elif mode == 2 and index + 4 < len(codes):
                    rgb = [max(0, min(255, value)) for value in codes[index + 2:index + 5]]
                    setattr(self, target, self._rgb_to_xterm(*rgb))
                    index += 4
            index += 1

    def feed(self, data: bytes) -> None:
        for char in self.decoder.decode(data):
            code = ord(char)

            if self.escape == "csi":
                if 0x40 <= code <= 0x7E:
                    if char == "m":
                        self._apply_sgr(self.csi_buffer)
                    self.escape = "text"
                    self.csi_buffer = ""
                else:
                    self.csi_buffer += char

                continue

            if self.escape == "osc":
                if char == "\a":
                    self.escape = "text"
                elif char == "\x1b":
                    self.escape = "osc-escape"
                continue

            if self.escape == "osc-escape":
                self.escape = "text" if char == "\\" else "osc"
                continue

            if self.escape == "escape":
                if char == "[":
                    self.escape = "csi"
                    self.csi_buffer = ""
                elif char == "]":
                    self.escape = "osc"
                else:
                    self.escape = "text"
                continue

            if char == "\x1b":
                self.escape = "escape"
            elif char == "\r":
                self.column = 0
            elif char == "\n":
                line = "".join(self.current).rstrip()
                self.lines.append((line, self.current_styles[:len(line)]))
                self.stored_chars += len(line)

                while len(self.lines) > self.MAX_LINES or self.stored_chars > self.MAX_CHARS:
                    self.stored_chars -= len(self.lines.popleft()[0])
                
                self.current = []
                self.current_styles = array("I")
                self.column = 0
            elif char == "\b":
                self.column = max(0, self.column - 1)
            elif char == "\t":
                spaces = 8 - self.column % 8

                for _ in range(spaces):
                    self._put(" ")
                
            elif code >= 32 and code != 127:
                self._put(char)

    def _put(self, char: str) -> None:
        if self.column >= self.MAX_LINE_CHARS:
            return

        style = self._style()
        
        if self.column < len(self.current):
            self.current[self.column] = char
            self.current_styles[self.column] = style
        else:
            gap = self.column - len(self.current)
            self.current.extend(" " * gap)
            self.current_styles.extend([style] * gap)
            self.current.append(char)
            self.current_styles.append(style)
        
        self.column += 1

    def visible(self, height: int) -> list[tuple[str, array]]:
        return (list(self.lines) + [("".join(self.current), self.current_styles)])[-height:]

    @staticmethod
    def ansi_line(line: str, styles: array, use_color: bool) -> str:
        if not use_color or not line:
            return line

        output: list[str] = []
        position = 0
        while position < len(line):
            style = styles[position] if position < len(styles) else 0
            end = position + 1
            while end < len(line) and end < len(styles) and styles[end] == style:
                end += 1

            foreground = style & 0x1FF
            background = (style >> 9) & 0x1FF
            flags = (style >> 18) & 0xF
            codes = ["0"]
            if flags & 1:
                codes.append("1")
            if flags & 2:
                codes.append("2")
            if flags & 4:
                codes.append("4")
            if flags & 8:
                codes.append("7")
            if foreground == 256:
                codes.append("39")
            elif foreground < 8:
                codes.append(str(30 + foreground))
            elif foreground < 16:
                codes.append(str(90 + foreground - 8))
            else:
                codes.extend(("38", "5", str(foreground)))
            if background == 256:
                codes.append("49")
            elif background < 8:
                codes.append(str(40 + background))
            elif background < 16:
                codes.append(str(100 + background - 8))
            else:
                codes.extend(("48", "5", str(background)))

            output.append(f"\x1b[{';'.join(codes)}m{line[position:end]}")
            position = end

        output.append("\x1b[0m")
        return "".join(output)


def wait_for_child(pid: int, terminate: bool = False) -> int:
    if terminate:
        try:
            os.killpg(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass

        deadline = time.monotonic() + 2.0

        while True:
            try:
                waited, status = os.waitpid(pid, os.WNOHANG)
            except InterruptedError:
                continue
            except ChildProcessError:
                return 1
            
            if waited:
                return os.waitstatus_to_exitcode(status)
            
            if time.monotonic() >= deadline:
                try:
                    os.killpg(pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

                break

            time.sleep(0.05)

    while True:
        try:
            _, status = os.waitpid(pid, 0)
            return os.waitstatus_to_exitcode(status)
        
        except InterruptedError:
            continue
        except ChildProcessError:
            return 1


def run_split_terminal(
    script_path: Path, repo: Path, env: dict[str, str], status_path: Path, started: float
) -> int:
    """Run the build in a PTY and render its output/status in separate curses panes."""
    try:
        import curses as curses_mod
    except ImportError as error:
        raise CursesUiError("Python curses support is unavailable") from error

    child_env = dict(env)
    child_env["TERM"] = os.environ.get("TERM", "xterm-256color")
    pid, master = pty.fork()
    if pid == 0:
        try:
            os.chdir(repo)
            os.execve(
                "/bin/bash",
                ["/bin/bash", "--noprofile", "--norc", str(script_path)],
                child_env,
            )
        except BaseException as error:
            os.write(2, f"Could not run generated script: {error}\n".encode())
            os._exit(127)

    logs = LogBuffer()
    exit_status: int | None = None
    color_pairs: dict[tuple[int, int], int] = {}
    color_count = 0
    default_colors = False

    basic_rgb = (
        (0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0),
        (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
        (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0),
        (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255),
    )

    def resolve_color(color: int, foreground: bool) -> tuple[int, bool]:
        if color == 256:
            if default_colors:
                return -1, False
            return (curses_mod.COLOR_WHITE if foreground else curses_mod.COLOR_BLACK), False

        if color < 16:
            if color >= 8 and color_count < 16:
                return color - 8, foreground
            return min(color, max(0, color_count - 1)), False

        if color_count >= 256:
            return color, False

        if color < 232:
            number = color - 16
            rgb = (
                (0 if number // 36 == 0 else 55 + 40 * (number // 36)),
                (0 if (number // 6) % 6 == 0 else 55 + 40 * ((number // 6) % 6)),
                (0 if number % 6 == 0 else 55 + 40 * (number % 6)),
            )
        else:
            gray = 8 + (color - 232) * 10
            rgb = (gray, gray, gray)
        limit = 16 if color_count >= 16 else 8
        nearest = min(
            range(limit),
            key=lambda index: sum((rgb[channel] - basic_rgb[index][channel]) ** 2 for channel in range(3)),
        )
        return nearest, nearest >= 8 and color_count < 16 and foreground

    def style_attr(style: int) -> int:
        foreground = style & 0x1FF
        background = (style >> 9) & 0x1FF
        flags = (style >> 18) & 0xF
        attr = 0
        if flags & 1:
            attr |= curses_mod.A_BOLD
        if flags & 2:
            attr |= getattr(curses_mod, "A_DIM", 0)
        if flags & 4:
            attr |= curses_mod.A_UNDERLINE
        if flags & 8:
            attr |= curses_mod.A_REVERSE

        if color_count:
            foreground, bright_bold = resolve_color(foreground, True)
            background, _ = resolve_color(background, False)
            if bright_bold:
                attr |= curses_mod.A_BOLD
            pair = color_pairs.get((foreground, background))
            if pair is None:
                pair = len(color_pairs) + 1
                if pair >= curses_mod.COLOR_PAIRS:
                    pair = 0
                else:
                    try:
                        curses_mod.init_pair(pair, foreground, background)
                        color_pairs[(foreground, background)] = pair
                    except curses_mod.error:
                        pair = 0
            attr |= curses_mod.color_pair(pair)
        return attr

    def ui(screen) -> None:
        nonlocal exit_status, color_count, default_colors
        curses_mod.noecho()
        curses_mod.raw()
        screen.keypad(True)
        screen.nodelay(True)

        try:
            if curses_mod.has_colors():
                curses_mod.start_color()
                color_count = curses_mod.COLORS
                try:
                    curses_mod.use_default_colors()
                    default_colors = True
                except curses_mod.error:
                    pass
        except curses_mod.error:
            color_count = 0

        try:
            curses_mod.curs_set(0)
        except curses_mod.error:
            pass

        while exit_status is None:
            rows, columns = screen.getmaxyx()
            pane_height = max(1, rows - 5)

            try:
                fcntl.ioctl(master, termios.TIOCSWINSZ, struct.pack("HHHH", pane_height, columns, 0, 0))
            except OSError:
                pass

            key = screen.getch()

            while key != -1:
                if 0 <= key <= 255:
                    try:
                        os.write(master, bytes([key]))
                    except OSError:
                        pass
                
                key = screen.getch()

            ready, _, _ = select.select([master], [], [], 0.2)

            if ready:
                try:
                    chunk = os.read(master, 65536)

                    if chunk:
                        logs.feed(chunk)
                    
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise

            screen.erase()
            log_height = max(1, rows - 5)

            for row, (line, styles) in enumerate(logs.visible(log_height)):
                if row >= log_height:
                    break

                pos = 0
                limit = min(len(line), max(0, columns - 1))
                while pos < limit:
                    style = styles[pos] if pos < len(styles) else 0
                    end = pos + 1
                    while end < limit and end < len(styles) and styles[end] == style:
                        end += 1
                    try:
                        screen.addnstr(row, pos, line[pos:end], end - pos, style_attr(style))
                    except curses_mod.error:
                        pass
                    pos = end

            if rows >= 5:
                divider = rows - 5
                screen.hline(divider, 0, curses_mod.ACS_HLINE, columns)

                try:
                    stage = status_path.read_text(encoding="utf-8").strip()
                except OSError:
                    stage = "Starting the build..."
                
                parts = stage.split(" | ")[-3:]
                status_lines = [f"Elapsed: {elapsed_text(started)}"] + parts

                for offset, line in enumerate(status_lines[:4], start=divider + 1):
                    if offset < rows:
                        try:
                            screen.addnstr(offset, 1, line, max(0, columns - 2), curses_mod.A_BOLD if offset == divider + 1 else 0)
                        except curses_mod.error:
                            pass
            
            screen.refresh()

            try:
                waited, wait_status = os.waitpid(pid, os.WNOHANG)
            except InterruptedError:
                continue

            if waited:
                while True:
                    ready, _, _ = select.select([master], [], [], 0)

                    if not ready:
                        break
                    try:
                        chunk = os.read(master, 65536)
                        if chunk:
                            logs.feed(chunk)
                        else:
                            break
                    
                    except OSError as error:
                        if error.errno != errno.EIO:
                            raise
                        break
                
                exit_status = os.waitstatus_to_exitcode(wait_status)

    interrupted = False
    ui_error: BaseException | None = None

    try:
        curses_mod.wrapper(ui)
    except KeyboardInterrupt:
        interrupted = True
    except BaseException as error:
        ui_error = error
    
    finally:
        try:
            os.close(master)
        except OSError:
            pass

        if exit_status is None:
            exit_status = wait_for_child(pid, terminate=interrupted or ui_error is not None)
        
    if interrupted:
        return 130
    
    if ui_error is not None:
        if isinstance(ui_error, curses_mod.error):
            raise CursesUiError(str(ui_error)) from ui_error
        
        raise ui_error

    if exit_status != 0:
        tail = (list(logs.lines) + ([("".join(logs.current), logs.current_styles)] if logs.current else []))[-50:]

        if tail:
            print("\n===== Build output tail =====\n")
            use_color = sys.stdout.isatty()
            print("\n".join(LogBuffer.ansi_line(line, styles, use_color) for line, styles in tail))
    else:
        last_line, styles = logs.lines[-1] if logs.lines else ("".join(logs.current), logs.current_styles)
        print("\n")
        print(LogBuffer.ansi_line(last_line, styles, sys.stdout.isatty()))

    return exit_status

def review_script(script_path: Path) -> None:

    pager = shutil.which("less")

    if pager and sys.stdin.isatty() and sys.stdout.isatty():
        subprocess.call([pager, "-FRX", str(script_path)])
    else:
        print(script_path.read_text(encoding="utf-8"))


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Build the Magnum FreeBSD bootstrap from README.md, skipping blocks marked #[AUTOMATED_DONTRUN]."
    )

    parser.add_argument(
        "-c",
        "--continue",
        dest="continue_section",
        metavar="SECTION",
        help="skip build commands before this guide section, e.g. 4.1 or 2.3.2",
    )
    path_source = parser.add_mutually_exclusive_group()
    path_source.add_argument(
        "-d",
        "--default",
        action="store_true",
        help="use the default MAGNUM_REPO and MAGNUM_BOOTSTRAP paths without prompting",
    )
    path_source.add_argument(
        "-e",
        "--envvar",
        action="store_true",
        help="read MAGNUM_REPO and MAGNUM_BOOTSTRAP from the current environment",
    )
    parser.add_argument(
        "-y",
        "--dont-ask",
        action="store_true",
        help="skip script review and use default paths unless -e is also given",
    )
    parser.add_argument(
        "-n",
        "--no-status",
        action="store_true",
        help="disable the split terminal status display",
    )

    args = parser.parse_args()
    continue_section = (
        args.continue_section.rstrip(".") if args.continue_section is not None else None
    )

    if args.envvar:
        repo = Path(os.environ.get("MAGNUM_REPO") or DEFAULT_REPO).expanduser().resolve()
        bootstrap = Path(
            os.environ.get("MAGNUM_BOOTSTRAP") or (repo / "build-bootstrap")
        ).expanduser().resolve()
    elif args.default or args.dont_ask:
        repo = DEFAULT_REPO.resolve()
        bootstrap = (repo / "build-bootstrap").resolve()
    else:
        repo = ask_path("MAGNUM_REPO", DEFAULT_REPO)
        bootstrap = ask_path("MAGNUM_BOOTSTRAP", repo / "build-bootstrap")
    
    guide_path = repo / "build-bootstrap" / "README.md"

    try:
        guide = guide_path.read_text(encoding="utf-8")
        blocks = shell_blocks_from_section(guide, continue_section)
    except (OSError, ValueError) as error:
        print(f"Error: {error}", file=sys.stderr)
        return 2

    home = os.environ.get("HOME", str(Path.home()))
    path = f"{bootstrap}/tools/bin:{home}/.cargo/bin:/usr/bin:/bin:/usr/bin/core_perl"

    try:
        nproc = subprocess.check_output(
            ["/usr/bin/nproc"], env={"PATH": path}, text=True, stderr=subprocess.PIPE
        ).strip()
    except (OSError, subprocess.CalledProcessError) as error:
        print(f"Error: could not determine the number of processors: {error}", file=sys.stderr)
        return 2
    
    if not nproc.isdigit():
        print(f"Error: nproc returned an invalid value: {nproc!r}", file=sys.stderr)
        return 2

    clean_env = {
        "HOME": os.environ.get("HOME", str(Path.home())),
        "MAGNUM_REPO": str(repo),
        "MAGNUM_BOOTSTRAP": str(bootstrap),
        "MAGNUM_TGT": MAGNUM_TARGET,
        "LC_ALL": "POSIX",
        "PATH": path,
        "MAKEFLAGS": f"-j{nproc}",
    }
    for variable in ("TERM", "COLORTERM", "NO_COLOR", "CLICOLOR", "CLICOLOR_FORCE"):
        if variable in os.environ:
            clean_env[variable] = os.environ[variable]

    script = generate_script(blocks)
    print(f"Generated {len(blocks)} runnable shell blocks from README.md.")

    with tempfile.TemporaryDirectory(prefix="magnum-bootstrap-") as temp_dir:
        script_path = Path(temp_dir) / "generated-bootstrap.sh"
        status_path = Path(temp_dir) / "current-stage"
        script_path.write_text(script, encoding="utf-8")
        script_path.chmod(0o700)
        status_path.write_text("Preparing bootstrap\n", encoding="utf-8")

        if not args.dont_ask:
            try:
                answer = input("Review the generated shell script before running? [y/N]: ")
            except (EOFError, KeyboardInterrupt):
                print("\nCancelled.")
                return 130
            
            if answer.strip().lower() in {"y", "yes"}:
                review_script(script_path)

                try:
                    answer = input("Run the generated script now? [Y/n]: ")
                except (EOFError, KeyboardInterrupt):
                    print("\nCancelled.")
                    return 130
                
                if answer.strip().lower() in {"n", "no"}:
                    print("Cancelled; generated script was not run.")
                    return 0

        clean_env["MAGNUM_BUILD_STATUS_FILE"] = str(status_path)
        started = time.monotonic()

        try:
            if not args.no_status and terminal_can_show_status():
                result = run_split_terminal(script_path, repo, clean_env, status_path, started)
            else:
                result = subprocess.call(
                    ["/bin/bash", "--noprofile", "--norc", str(script_path)],
                    cwd=repo,
                    env=clean_env,
                )
        except OSError as error:
            result = 127
            print(f"Could not run generated script: {error}", file=sys.stderr)
        except CursesUiError as error:
            result = 1
            print(f"Could not initialize the split terminal display: {error}", file=sys.stderr)
        
        elapsed = elapsed_text(started) + " elapsed."

        if result == 0:
            print("\nDONE!")
            print(elapsed)
        else:
            print("\nFAILED!")
            print(elapsed)
            print(f"The generated script exited with code {result}.", file=sys.stderr)

        return result

if __name__ == "__main__":
    try:
        exit_code = main()
    except KeyboardInterrupt:
        print("\nInterrupted.", file=sys.stderr)
        exit_code = 130
    raise SystemExit(exit_code)
