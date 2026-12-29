"""A price list selects its own calculation plugin at runtime."""
from importlib import import_module
import json
from pathlib import Path

data = Path(__file__).parent / "katalog" / "fiyat listesi.json"
order = json.loads(data.read_text(encoding="utf-8"))
plugin = import_module(order["plugin"])
print(json.dumps(plugin.price(order["lines"], order["discount"])))
