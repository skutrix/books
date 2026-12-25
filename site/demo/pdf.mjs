// Invoices and bank statements as one-page PDFs whose text can be read, as a vendor's or a bank's own would be.

const money = (cents) => `$${(cents / 100).toLocaleString('en-US', { minimumFractionDigits: 2 })}`
const long = (date) => new Date(`${date}T00:00:00Z`).toLocaleDateString('en-US', { timeZone: 'UTC', month: 'long', day: 'numeric', year: 'numeric' })

export function invoicePdf({ vendor, number, date, item, cents }) {
  const total = money(cents)
  const words = [
    [56, 770, 20, vendor],
    [56, 735, 13, 'Invoice'],
    [56, 705, 10, `Invoice number: ${number}`],
    [56, 690, 10, `Invoice date: ${long(date)}`],
    [56, 655, 10, 'Bill to'],
    [56, 640, 10, 'Acme Inc'],
    [56, 595, 10, item],
    [470, 595, 10, total],
    [56, 560, 10, 'Subtotal'],
    [470, 560, 10, total],
    [56, 543, 10, 'Tax (0%)'],
    [470, 543, 10, '$0.00'],
    [56, 520, 12, 'Total in USD'],
    [470, 520, 12, total],
  ]
  return page(words, [580, 537])
}

export function statementPdf({ bank, account, ending, start, end, opening, closing, moneyIn, moneyOut, lines }) {
  const signed = (cents) => (cents < 0 ? `-${money(-cents)}` : money(cents))
  const words = [
    [56, 770, 20, bank],
    [56, 735, 13, `${account}, account ending ${ending}`],
    [56, 705, 10, `Statement period: ${long(start)} through ${long(end)}`],
    ...[['Beginning balance', opening], ['Deposits', moneyIn], ['Withdrawals', moneyOut], ['Ending balance', closing]].flatMap(([label, cents], i) => [
      [56, 675 - i * 15, 10, label],
      [470, 675 - i * 15, 10, signed(cents)],
    ]),
    ...lines.flatMap((l, i) => [
      [56, 595 - i * 16, 10, `${l.date.slice(5, 7)}/${l.date.slice(8)}`],
      [110, 595 - i * 16, 10, l.text],
      [470, 595 - i * 16, 10, signed(l.cents)],
    ]),
  ]
  return page(words, [612])
}

function page(words, rules) {
  const text = words.map(([x, y, size, w]) => `BT /F1 ${size} Tf ${x} ${y} Td (${w.replace(/[\\()]/g, '\\$&')}) Tj ET`).join('\n')
  const drawing = `${text}\n0.8 G ${rules.map((y) => `56 ${y} m 539 ${y} l S`).join(' ')}`
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>',
    `<< /Length ${drawing.length} >>\nstream\n${drawing}\nendstream`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>',
  ]
  let file = '%PDF-1.4\n'
  const offsets = objects.map((body, i) => {
    const offset = file.length
    file += `${i + 1} 0 obj\n${body}\nendobj\n`
    return offset
  })
  const xref = file.length
  file += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${offsets.map((o) => `${String(o).padStart(10, '0')} 00000 n \n`).join('')}`
  file += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`
  return Buffer.from(file, 'latin1')
}
