using System;
using System.Collections.Generic;
using Autodesk.Revit.ApplicationServices;
using Autodesk.Revit.DB;
using Autodesk.Revit.DB.Events;
using Autodesk.Revit.UI;
using Autodesk.Revit.UI.Events;

namespace Bimmux.RevitDaemon
{
    /// <summary>
    /// Zero-click auto-starting Revit ExternalApplication entry point for Bimmux.
    /// Starts Named Pipe RPC immediately in OnStartup and tracks Revit lifecycle events.
    /// </summary>
    public sealed class App : IExternalApplication
    {
        private InstanceRegistry _registry;
        private RevitExecutor _executor;
        private PipeServer _pipeServer;
        private ExternalEvent _externalEvent;
        private UIControlledApplication _uiControlledApp;

        public Result OnStartup(UIControlledApplication application)
        {
            _uiControlledApp = application;
            _registry = new InstanceRegistry();

            try
            {
                var ctrl = application.ControlledApplication;
                _registry.SetRevitInfo(ctrl.VersionNumber, ctrl.VersionBuild, ctrl.VersionName);

                _executor = new RevitExecutor(_registry);
                _externalEvent = ExternalEvent.Create(_executor);
                _executor.AttachExternalEvent(_externalEvent);

                ctrl.ApplicationInitialized += OnApplicationInitialized;
                ctrl.DocumentOpened += OnDocumentChanged;
                ctrl.DocumentCreated += OnDocumentChanged;
                ctrl.DocumentClosed += OnDocumentClosed;
                ctrl.DocumentSaved += OnDocumentChanged;
                ctrl.DocumentSavedAs += OnDocumentChanged;
                application.ViewActivated += OnViewActivated;
                application.DialogBoxShowing += _executor.OnDialogBoxShowing;

                _pipeServer = new PipeServer(_registry, _executor);
                _pipeServer.Start();

                _registry.Log($"OnStartup complete (Revit {ctrl.VersionNumber} / {ctrl.VersionBuild})");
                return Result.Succeeded;
            }
            catch (Exception ex)
            {
                _registry.Log("FATAL OnStartup failed: " + ex);
                return Result.Failed;
            }
        }

        public Result OnShutdown(UIControlledApplication application)
        {
            try
            {
                var ctrl = application.ControlledApplication;
                ctrl.ApplicationInitialized -= OnApplicationInitialized;
                ctrl.DocumentOpened -= OnDocumentChanged;
                ctrl.DocumentCreated -= OnDocumentChanged;
                ctrl.DocumentClosed -= OnDocumentClosed;
                ctrl.DocumentSaved -= OnDocumentChanged;
                ctrl.DocumentSavedAs -= OnDocumentChanged;
                application.ViewActivated -= OnViewActivated;
                if (_executor != null)
                    application.DialogBoxShowing -= _executor.OnDialogBoxShowing;

                _pipeServer?.Dispose();
                _externalEvent?.Dispose();
                _registry?.Log("OnShutdown complete");
                _registry?.Cleanup();
            }
            catch
            {
                // Keep Revit shutdown clean.
            }

            return Result.Succeeded;
        }

        private void OnApplicationInitialized(object sender, ApplicationInitializedEventArgs e)
        {
            try
            {
                _registry.SetInitialized(true);
                if (sender is Application app)
                    RefreshDocumentsFromApplication(app, activatedTitle: null, candidateTitle: null);
                _registry.Log("ApplicationInitialized fired");
            }
            catch (Exception ex)
            {
                _registry.Log("WARN OnApplicationInitialized error: " + ex.Message);
            }
        }

        private void OnDocumentChanged(object sender, RevitAPIPostDocEventArgs e)
        {
            try
            {
                // Links open (and save) as documents too, but the user never works in them.
                var doc = e.Document;
                if (doc?.Application != null && !doc.IsLinked)
                    RefreshDocumentsFromApplication(doc.Application, activatedTitle: null, candidateTitle: doc.Title);
            }
            catch (Exception ex)
            {
                _registry.Log("WARN OnDocumentChanged error: " + ex.Message);
            }
        }

        private void OnDocumentClosed(object sender, DocumentClosedEventArgs e)
        {
            try
            {
                if (sender is Application app)
                    RefreshDocumentsFromApplication(app, activatedTitle: null, candidateTitle: null);
            }
            catch (Exception ex)
            {
                _registry.Log("WARN OnDocumentClosed error: " + ex.Message);
            }
        }

        private void OnViewActivated(object sender, ViewActivatedEventArgs e)
        {
            try
            {
                var doc = e.CurrentActiveView?.Document;
                if (doc?.Application != null)
                    RefreshDocumentsFromApplication(doc.Application, activatedTitle: doc.Title, candidateTitle: null);
            }
            catch (Exception ex)
            {
                _registry.Log("WARN OnViewActivated error: " + ex.Message);
            }
        }

        private void RefreshDocumentsFromApplication(Application app, string activatedTitle, string candidateTitle)
        {
            var names = new List<string>();
            foreach (Document d in app.Documents)
            {
                if (d != null && !d.IsLinked)
                    names.Add(d.Title ?? string.Empty);
            }
            string active = InstanceRegistry.ResolveActiveDocument(activatedTitle, _registry.ActiveDocument, candidateTitle, names);
            _registry.UpdateDocuments(active, names);
        }
    }
}
