"""All numbers are integer kuruş; round the final bill to the nearest kuruş."""


def price(lines, discount):
    gross = sum(unit * count for unit, count in lines)
    net = (gross * (100 - discount) + 50) // 100
    return {"items": sum(count for _, count in lines), "gross": gross, "net": net}
