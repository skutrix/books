// A year in the life of Acme Inc: a small software company with one founder. Every name and figure is invented.

const iso = (date) => date.toISOString().slice(0, 10)
const dollars = (cents) => (cents / 100).toFixed(2)

/** The same numbers every time, so that two runs on one day give the same books. */
function random(seed) {
  let state = seed
  return () => {
    state = (state * 1103515245 + 12345) % 2147483648
    return state / 2147483648
  }
}

const VENDORS = {
  hostco: { vendor: 'Hostco LLC', text: 'HOSTCO LLC CLOUD', item: 'Cloud hosting', code: '6000', account: 'checking' },
  maildrop: { vendor: 'Maildrop Inc', text: 'MAILDROP INC', item: 'Email sending, monthly plan', code: '6010', account: 'card' },
  tracklane: { vendor: 'Tracklane Inc', text: 'TRACKLANE INC', item: 'Issue tracker, 2 seats', code: '6010', account: 'card' },
  pixelworks: { vendor: 'Pixelworks Design', text: 'PIXELWORKS DESIGN', item: 'Product design', code: '6100', account: 'checking' },
  northfield: { vendor: 'Northfield Tax LLP', text: 'NORTHFIELD TAX LLP', item: 'Quarterly review of the books', code: '6200', account: 'checking' },
}

const RULES = [
  { pattern: 'HOSTCO', code: '6000', memo: 'Cloud hosting', why: 'Hostco bills **6000 Cloud Hosting and Infrastructure** every month.' },
  { pattern: 'MAILDROP', code: '6010', memo: 'Email sending', why: 'Maildrop is a monthly software plan, so it goes to **6010 Software Subscriptions**.' },
  { pattern: 'TRACKLANE', code: '6010', memo: 'Issue tracker', why: 'Tracklane is a monthly software plan, so it goes to **6010 Software Subscriptions**.' },
  { pattern: 'MONTHLY SERVICE FEE', code: '6400', memo: 'Bank fee', why: 'The bank takes this fee every month. It goes to **6400 Bank Fees**.' },
  { pattern: 'STRIPE TRANSFER', code: '1200', memo: 'Payout', why: 'A payout moves money Stripe already held for us. The sales are booked when customers pay, so this is **1200 Stripe Clearing**, not income.' },
]

/** The twelve months up to today: bank and card lines, Stripe's activity, and the ends of the months that are over. */
export function year(now) {
  // The day where the owner is, which near midnight is not the day in UTC.
  const today = iso(new Date(now - now.getTimezoneOffset() * 60000))
  const [y, m] = today.split('-').map(Number)
  const next = random(7)
  const lines = []
  const stripe = []
  const monthEnds = []
  let refs = 1000

  const add = (line) => {
    if (line.date <= today) lines.push({ ref: `R${++refs}`, then: 'post', ...line })
  }
  const bill = (key, date, cents, more = {}) => {
    const { vendor, text, item, code, account } = VENDORS[key]
    add({
      account,
      date,
      cents: -cents,
      text,
      code,
      why: `${vendor} billed this amount: ${item.toLowerCase()}.`,
      invoice: { vendor, number: `${key.slice(0, 2).toUpperCase()}-${2000 + lines.length}`, date, item, cents },
      ...more,
    })
  }

  let held = 0
  let cardDue = 0
  for (let i = 0; i < 12; i++) {
    const month = (day) => iso(new Date(Date.UTC(y, m - 12 + i, day)))
    const last = new Date(Date.UTC(y, m - 11 + i, 0)).getUTCDate()
    if (i === 0) {
      add({ account: 'checking', date: month(2), cents: 1500000, text: 'WIRE FROM JANE DOE', code: '3100', why: 'Jane Doe, the founder, put this money into the company. It is **3100 Additional Paid-in Capital**, not income.' })
    }

    // Customers pay $29 a month through Stripe, which pays out each Friday what it holds.
    const sales = Array.from({ length: 58 + i * 9 }, () => 1 + Math.floor(next() * 28))
    for (let d = 1; d <= last && month(d) <= today; d++) {
      const date = month(d)
      for (const _ of sales.filter((s) => s === d)) {
        stripe.push({ id: `txn_demo_${stripe.length + 1}`, type: 'charge', date, cents: 2900, fee: 114, text: 'Acme Pro, monthly' })
        held += 2900 - 114
      }
      if (new Date(date).getUTCDay() === 5 && held > 0) {
        stripe.push({ id: `txn_demo_${stripe.length + 1}`, type: 'payout', date, cents: -held, fee: 0, text: 'STRIPE PAYOUT' })
        add({ account: 'checking', date, cents: held, text: 'STRIPE TRANSFER ACME INC', code: '1200', why: 'A payout from Stripe.' })
        held = 0
      }
    }

    bill('hostco', month(4), 14200 + i * 1130 + Math.floor(next() * 900))
    bill('maildrop', month(7), 4500)
    bill('tracklane', month(11), 2400)
    if (i % 2 === 1) bill('pixelworks', month(18), 90000 + Math.floor(next() * 4) * 15000)
    if (i % 3 === 2) bill('northfield', month(21), 45000, i === 11 ? { then: 'propose' } : {})
    add({ account: 'checking', date: month(last), cents: -1500, text: 'MONTHLY SERVICE FEE', code: '6400', why: 'The bank’s monthly fee.' })

    // The card is paid in full the month after.
    if (cardDue > 0) {
      add({ account: 'checking', date: month(15), cents: -cardDue, text: 'BUSINESS CARD PAYMENT', transfer: true, ref: `PAY${i}-OUT`, why: 'This pays off the card. The purchases are booked already, so it lowers **2100 Credit Card** and is not an expense.' })
      add({ account: 'card', date: month(15), cents: cardDue, text: 'PAYMENT THANK YOU', transfer: true, ref: `PAY${i}` })
    }
    cardDue = 4500 + 2400
    if (month(last) < today) monthEnds.push(month(last))
  }

  // The last days, not dealt with yet: four charges of $20.00 and the invoice for one of them.
  const ago = (days) => iso(new Date(Date.parse(today) - days * 86400000))
  const twenty = { account: 'card', cents: -2000 }
  add({ ...twenty, date: ago(6), text: 'DRAFTLY PRO PLAN', code: '6010', then: 'propose', why: 'Draftly is a writing tool, so this is **6010 Software Subscriptions**. Its invoice has not arrived yet.' })
  add({
    ...twenty,
    date: ago(4),
    text: 'MODELCO PBC',
    code: '6010',
    then: 'ask',
    why: 'Modelco sells a chat plan for $20.00 a month, and also API credit in any amount. The plan seems more likely.',
    invoice: { vendor: 'Modelco PBC', number: 'MO-4471', date: ago(4), item: 'Prepaid purchase', cents: 2000 },
    ask: {
      question: 'Is this $20.00 Modelco charge the chat plan you use, or API credit for the product?',
      note: '- The amount fits both.\n- The invoice says only “Prepaid purchase”.\n- There is no earlier Modelco charge to compare with.',
      choices: [
        { label: 'The chat plan (6010 Software Subscriptions)', code: '6010' },
        { label: 'API credit for the product (6000 Cloud Hosting and Infrastructure)', code: '6000' },
      ],
    },
  })
  add({ ...twenty, date: ago(3), text: 'FORMKIT CO', then: 'leave' })
  add({ ...twenty, date: ago(2), text: 'SKETCHBOX LTD', then: 'leave' })
  add({ account: 'card', cents: -5000, date: ago(1), text: 'STATE FILING OFFICE', then: 'leave' })
  add({ account: 'card', cents: -8640, date: ago(1), text: 'OAKDESK SUPPLY CO', then: 'leave' })
  add({ account: 'card', cents: -24000, date: today, text: 'ADLANTERN ADS', then: 'leave' })

  return { lines, stripe, monthEnds, rules: RULES }
}

export const bankCsv = (lines) => ['Date,Description,Amount,Reference', ...lines.map((l) => `${l.date},${l.text},${dollars(l.cents)},${l.ref}`)].join('\n')

export const stripeCsv = (rows) =>
  ['id,Type,Amount,Fee,Net,Currency,Created (UTC),Description', ...rows.map((r) => `${r.id},${r.type},${dollars(r.cents)},${dollars(r.fee)},${dollars(r.cents - r.fee)},usd,${r.date} 12:00,${r.text}`)].join('\n')
