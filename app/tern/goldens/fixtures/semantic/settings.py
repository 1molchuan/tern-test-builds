"""Settings read from the environment: the fixture of the semantic
highlighting golden. The grammar alone can't tell the imported classes where
they are used, `cls`, nor which names are method calls."""

import os
from dataclasses import dataclass
from pathlib import Path


@dataclass
class Settings:
    root: Path
    debug: bool = False

    @classmethod
    def from_env(cls) -> "Settings":
        root = Path(os.environ.get("APP_ROOT", "."))
        return cls(root=root.resolve(), debug=os.environ.get("DEBUG") == "1")

    def describe(self) -> str:
        return f"{self.root.name} (debug={self.debug})"


print(Settings.from_env().describe())
