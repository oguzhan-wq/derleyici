"""Produce a stock order spreadsheet and shortage heatmap in the current directory."""
import json

from openpyxl import Workbook
from PIL import Image
from stok import DAYS, orders


def main():
    workbook = Workbook()
    sheet = workbook.active
    sheet.title = "Sipariş"
    sheet.append(["Depo", "Ürün", "Mevcut", "Hedef", "Sipariş"])
    sheet.freeze_panes = "A2"
    heatmap = Image.new("RGB", (128, 16))
    total = 0
    for depot, item, stock, target, quantity in orders():
        sheet.append([depot, item, stock, target, quantity])
        total += quantity
        intensity = round(255 * quantity / target)
        heatmap.putpixel((item - 1, depot - 1), (intensity, 255 - intensity, 70))
    sheet.auto_filter.ref = sheet.dimensions
    workbook.save("siparis.xlsx")
    heatmap.resize((1024, 128), Image.Resampling.NEAREST).save("stok.png")
    print(json.dumps({"days": DAYS, "total": total}))


if __name__ == "__main__":
    main()
