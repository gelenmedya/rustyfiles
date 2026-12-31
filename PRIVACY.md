# Privacy policy

rustyfiles has no telemetry, analytics, crash reporting or accounts. It keeps settings and local data on your PC.
This can include logs and a cache of events from calendars you add. Some features make requests in the background.
HyperSearch and Start's search read the bookmarks of Chrome and Edge to show them as results. They stay on your PC, and
"Search Chrome and Edge bookmarks too" in Settings turns it off.

On Windows, **AI document search** indexes the current folder and its subfolders when you press Search.
It saves file paths, timestamps, extracted text (including text recognized in pictures and PDF pages) and
optional embeddings in a separate index for each folder. Windows encrypts it for your account. Anyone
running software as you may be able to read it. The index lives in `%LOCALAPPDATA%\rustyfiles\document-search`
or in the test configuration folder. Search the folder again to refresh changed or deleted files.
**Clear index** lets you remove the current folder's index or every document index for this account.
If you indexed overlapping folders, clear both copies. Clearing the index leaves the originals alone.

This program will not transfer any information to other networked systems unless specifically requested by the user or the person
installing or operating it. The connections it can make are listed here, each with what starts it and how to control it.

| Connection | When | What is sent | How to control it |
|---|---|---|---|
| **AI document search with Ollama** (`127.0.0.1:11434`) | Opening the dialog checks installed models and their capabilities. Search uses the models you select. | A chat model receives your query and instructions for related words. An embedding model receives your query and passages of document text, including OCR. A local server can be shared by Windows users. | Leave both model choices off for keyword search. Use only a local service you trust. |
| **Related terms with OpenAI or Claude** (`api.openai.com`, `api.anthropic.com`) | Only after you pick the provider, enter its API key and confirm **Send once**. | The provider gets the API key, model name, fixed instructions and the query shown. The app adds no paths, document passages, results or embeddings to this request. | The app does not save the key. Cancel to skip the request. The provider's own data policies apply. |
| **AI search with Ollama** (`127.0.0.1:11434`) | Opening AI search lists installed models. “Suggest filter” checks the chosen model and asks it for a name filter. | The model name, fixed instructions and the description you submit. No folder path, file list or file contents are added. | Optional. Ordinary searches never contact Ollama. |
| **Updates** from GitHub (`api.github.com`, `github.com`) | About 30 seconds after startup and every two hours with automatic checks on, or when you press "Check for updates" | A request for releases, then a download if needed | In Settings › System › Updates turn off "Check for and download updates automatically" (on by default). The Microsoft Store manages updates for its edition. |
| **Add-on and theme catalogue** (`raw.githubusercontent.com`, `api.github.com`, `github.com` and hosts in the catalogue) | When you open Settings › Add-ons or install or update an item | Requests for lists, pictures, stars and download counts, then the chosen download | Avoid the page for manual requests. See the next row for background checks. |
| **Installed add-ons** | With add-ons installed, about 30 seconds after startup and every six hours | A request for the add-on list to compare versions, then any automatic downloads | "Update add-ons automatically" is off by default. It controls installation. Background checks continue while you have add-ons installed. |
| **Weather in the Dock** from Open-Meteo (`api.open-meteo.com`, `geocoding-api.open-meteo.com`) | With the Dock running and a city or location enabled. Refreshes after 30 minutes on success. After a failure it retries after 5, 10, 20 and then 30 minutes. An unknown city waits an hour. | The city you typed or your position rounded to about a kilometre | Leave the city empty and "Use my location" off. |
| **Calendars in the Dock** | At startup and every 30 minutes when calendar addresses are configured | A request to each address you entered | Remove the addresses. Enter one per line to subscribe. |
| **Web search** in HyperSearch | Only when you pick "Search the web" | Your search text, to the search engine you chose, in your browser | Do not pick a web result |
| **Ferry** (files to your other computers) | Only when you turn Ferry on (off by default) | Device discovery and the files you send, on your local network only, directly between your devices | Leave Ferry off |
| **Sharing a speed test result** (`rustyfiles.com`) | Only when you press Share or copy its link | Results, timestamp, versions and machine details such as processor, memory and disk for a short link. If that fails, the link itself carries the data. | Do not share it |
| **Git** (fetch, pull, push) | Only when you press it | What Git itself sends to your repository's server | Do not press it |
| **Links** (GitHub, the website, Discord, donations) | Only when you click them | Your browser opens the page | Do not click them |

An add-on is a separate program, most of them by other people: what it connects to is described in its own repository.

Network folders, FTP servers and phones you open are reached because you opened them, with the credentials you gave Windows or the app.

## Third parties

When one of the connections above is used, that service's own privacy policy applies:
[GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement),
[Open-Meteo](https://open-meteo.com/en/terms#privacy), and the search engine you chose in Settings.

## Uninstalling

rustyfiles is removed with Windows Settings › Apps › Installed apps › rustyfiles › Uninstall (or `scoop uninstall rustyfiles` for the
Scoop copy). Your settings stay in `%APPDATA%\rustyfiles` until you delete that folder. Anything rustyfiles changed in
Windows on your request (default file manager, Open / Save dialogs, the Dock) is given back when you turn it off in Settings.

Questions: open an issue at https://github.com/gelenmedya/rustyfiles/issues.
