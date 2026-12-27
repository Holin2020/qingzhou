package com.qingzhou.app;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;

/**
 * v27: read-only provider exposing ONLY regular files saved directly in filesDir/documents/
 * (copies downloaded by QzFiles for opening/sharing via a system chooser). No directory listings,
 * no arbitrary paths, no writes, no external storage permissions. Authority: <package>.docfileprovider.
 */
public final class DocumentProvider extends ContentProvider {
    private static final String DIR = "documents";

    public static Uri getUriForFile(Context context, String authority, File file) {
        try {
            if (context == null || file == null || authority == null || authority.isEmpty()) throw new IllegalArgumentException("invalid document uri parameters");
            File base = new File(context.getFilesDir(), DIR).getCanonicalFile();
            File target = file.getCanonicalFile();
            if (!base.equals(target.getParentFile())) throw new IllegalArgumentException("file is outside documents directory");
            String name = target.getName();
            if (!validName(name)) throw new IllegalArgumentException("invalid document file name");
            return new Uri.Builder().scheme("content").authority(authority).appendPath(DIR).appendPath(name).build();
        } catch (IOException e) { throw new IllegalArgumentException("invalid document file", e); }
    }

    private static boolean validName(String name) {
        if (name == null || name.isEmpty() || name.length() > 120 || name.contains("..")) return false;
        if (name.charAt(0) == '.') return false;
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            if (c == '/' || c == '\\' || c < 0x20 || c == 0x7f) return false;
        }
        return true;
    }

    private File resolve(Uri uri) throws FileNotFoundException {
        try {
            if (uri == null) throw new FileNotFoundException("missing uri");
            java.util.List<String> segs = uri.getPathSegments();
            if (segs == null || segs.size() != 2 || !DIR.equals(segs.get(0))) throw new FileNotFoundException("invalid path");
            String name = segs.get(1);
            if (!validName(name)) throw new FileNotFoundException("invalid file name");
            Context ctx = getContext(); if (ctx == null) throw new FileNotFoundException("no context");
            File base = new File(ctx.getFilesDir(), DIR).getCanonicalFile();
            File target = new File(base, name).getCanonicalFile();
            if (!base.equals(target.getParentFile())) throw new FileNotFoundException("outside documents");
            if (!target.exists() || !target.isFile()) throw new FileNotFoundException("missing file");
            return target;
        } catch (FileNotFoundException e) { throw e; } catch (Exception e) { throw new FileNotFoundException("unreadable document file"); }
    }

    @Override public boolean onCreate() { return true; }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (mode != null && !"r".equals(mode)) throw new SecurityException("document provider is read-only");
        return ParcelFileDescriptor.open(resolve(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override public String getType(Uri uri) {
        try {
            String n = resolve(uri).getName().toLowerCase(java.util.Locale.ROOT);
            if (n.endsWith(".docx")) return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
            if (n.endsWith(".xlsx")) return "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
            if (n.endsWith(".pptx")) return "application/vnd.openxmlformats-officedocument.presentationml.presentation";
            if (n.endsWith(".pdf")) return "application/pdf";
            if (n.endsWith(".png")) return "image/png";
            if (n.endsWith(".jpg") || n.endsWith(".jpeg")) return "image/jpeg";
            if (n.endsWith(".webp")) return "image/webp";
            if (n.endsWith(".gif")) return "image/gif";
            if (n.endsWith(".txt") || n.endsWith(".md") || n.endsWith(".csv") || n.endsWith(".json") || n.endsWith(".log")) return "text/plain";
            return "application/octet-stream";
        } catch (Exception e) { return null; }
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] selectionArgs, String sortOrder) {
        try {
            File f = resolve(uri);
            MatrixCursor c = new MatrixCursor(new String[]{ OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE });
            c.addRow(new Object[]{ f.getName(), f.length() });
            return c;
        } catch (Exception e) { return null; }
    }

    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException("read-only provider"); }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] selectionArgs) { throw new UnsupportedOperationException("read-only provider"); }
    @Override public int delete(Uri uri, String selection, String[] selectionArgs) { throw new UnsupportedOperationException("read-only provider"); }
}
