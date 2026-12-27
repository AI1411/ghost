"""Small terminal-screen model used by pseudo-terminal validation scripts."""

import unicodedata


class TerminalScreen:
    def __init__(self, width=80, height=24):
        self.width = width
        self.height = height
        self.grid = [[" "] * width for _ in range(height)]
        self.row = 0
        self.col = 0
        self.csi = None

    def feed(self, text):
        for char in text:
            if self.csi is not None:
                if self.csi == "" and char == "[":
                    self.csi = "["
                elif self.csi and "@" <= char <= "~":
                    self.finish_csi(self.csi, char)
                    self.csi = None
                else:
                    self.csi += char
                continue
            if char == "\x1b":
                self.csi = ""
            elif char == "\r":
                self.col = 0
            elif char == "\n":
                self.row = min(self.height - 1, self.row + 1)
            elif char == "\b":
                self.col = max(0, self.col - 1)
            elif char >= " " and not unicodedata.combining(char):
                if self.row < self.height and self.col < self.width:
                    self.grid[self.row][self.col] = char
                width = 2 if unicodedata.east_asian_width(char) in ("W", "F") else 1
                self.col += width

    def finish_csi(self, params, final):
        if params.startswith("["):
            params = params[1:]
        if params.startswith("?"):
            return
        values = [part for part in params.split(";") if part and not part.startswith("?")]
        def number(index, default):
            try:
                return int(values[index])
            except (IndexError, ValueError):
                return default
        if final in ("H", "f"):
            self.row = max(0, min(self.height - 1, number(0, 1) - 1))
            self.col = max(0, min(self.width - 1, number(1, 1) - 1))
        elif final == "A":
            self.row = max(0, self.row - number(0, 1))
        elif final == "B":
            self.row = min(self.height - 1, self.row + number(0, 1))
        elif final == "C":
            self.col = min(self.width - 1, self.col + number(0, 1))
        elif final == "D":
            self.col = max(0, self.col - number(0, 1))
        elif final == "J" and number(0, 0) == 2:
            self.grid = [[" "] * self.width for _ in range(self.height)]
            self.row = self.col = 0
        elif final == "K":
            mode = number(0, 0)
            if mode == 0:
                for col in range(self.col, self.width):
                    self.grid[self.row][col] = " "
            elif mode == 2:
                self.grid[self.row] = [" "] * self.width

    def lines(self):
        return ["".join(row).rstrip() for row in self.grid]

    def text(self):
        return "\n".join(self.lines())

    def selection_row(self):
        for index, line in enumerate(self.lines(), start=1):
            if line.startswith(">"):
                return index
        return None
