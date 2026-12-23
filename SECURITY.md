# Security

Skutrix Books holds financial records and the keys to bank feeds, mail and vendors, so reports are taken seriously.

## Reporting

**Do not open a public issue.** On this repository's page, choose **Security**, then **Report a vulnerability**. Only the maintainer sees it.

Say what you found, how to repeat it, and what someone could do with it. Please use invented data. You should hear back within a week. This is a small project without a bounty, but you will be credited if you want to be.

## Supported versions

The latest release, and the latest beta if it is newer.

## What counts

Of particular interest:

- An agent doing what its role does not allow: posting without a review, reviewing its own work, deleting, changing setup.
- Text in a document, an email or a bank line that makes an agent or the app act on it.
- A web page or another program reaching the local server without a token.
- A credential in the books, a log, a backup, an export or an error.
- A way to change a posted entry without it showing.

Known, and not a vulnerability by itself: the books and their backup are not encrypted, so anyone who can read the folder can read them. Use your computer's disk encryption. What an assistant reads from the books is sent to the AI provider you chose.
